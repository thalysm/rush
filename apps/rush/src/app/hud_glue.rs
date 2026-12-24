//! Ligação entre a janela (`App`) e a HUD animada (`crate::hud`): qual alvo
//! está sob o ponteiro, a leitura do estado do navegador a cada quadro e o
//! desenho dos botões e da lista de abas.

use std::time::Instant;

use rush_core::display_host;
use rush_gfx::{Color, Rect};

use super::{App, Hit, HOME};
use crate::hud::{HudInput, TabInfo, TabView, Target};
use crate::icons::{self, Icon};
use crate::shortcuts::Action;
use crate::ui::{Geom, Painter};

/// Botões da barra de busca: anterior, próximo e fechar.
pub(super) fn find_bar_buttons(fb: Rect) -> [Rect; 3] {
    [
        Rect::new(fb.right() - 78.0, fb.y + 6.0, 22.0, 26.0),
        Rect::new(fb.right() - 54.0, fb.y + 6.0, 22.0, 26.0),
        Rect::new(fb.right() - 28.0, fb.y + 6.0, 22.0, 26.0),
    ]
}

impl App {
    /// O alvo da HUD sob o ponteiro.
    pub(super) fn hud_target(&self) -> Target {
        let (x, y) = self.mouse;
        if let Some(m) = &self.ctx_menu {
            return m.hover.map_or(Target::None, Target::Menu);
        }
        if let Some(fb) = self.find_bar_rect() {
            if fb.contains(x, y) {
                let [prev, next, close] = find_bar_buttons(fb);
                return if prev.contains(x, y) {
                    Target::FindPrev
                } else if next.contains(x, y) {
                    Target::FindNext
                } else if close.contains(x, y) {
                    Target::FindClose
                } else {
                    Target::None
                };
            }
        }
        let tab = (!self.tabs.is_empty()).then(|| self.tabs.active());
        let id = |i: usize| self.tabs.iter().nth(i).map(|t| t.id);
        match self.hover {
            Hit::Back if tab.is_some_and(|t| t.history.can_back()) => Target::Back,
            Hit::Forward if tab.is_some_and(|t| t.history.can_forward()) => Target::Forward,
            Hit::Reload => Target::Reload,
            Hit::Compact => Target::Compact,
            Hit::Bookmark => Target::Bookmark,
            Hit::Badge(b) => b.target(),
            Hit::NewTab => Target::NewTab,
            Hit::Home => Target::Home,
            Hit::Settings => Target::Settings,
            Hit::Downloads => Target::Downloads,
            Hit::Tab(i) => id(i).map_or(Target::None, Target::Tab),
            Hit::TabClose(i) => id(i).map_or(Target::None, Target::TabClose),
            Hit::Extra(super::sidebar::XHit::TabAudio(i)) => {
                id(i).map_or(Target::None, Target::TabAudio)
            }
            Hit::Top(super::topbar::TopHit::Back) if !tab.is_some_and(|t| t.history.can_back()) => {
                Target::None
            }
            Hit::Top(super::topbar::TopHit::Forward)
                if !tab.is_some_and(|t| t.history.can_forward()) =>
            {
                Target::None
            }
            Hit::Top(h) => super::topbar::target(h),
            _ => Target::None,
        }
    }

    /// Atualiza o hover da HUD; pede quadro se mudou.
    pub(super) fn update_hud_hover(&mut self) {
        let t = self.hud_target();
        if self.ui_anim.set_hover(t, Instant::now()) {
            self.redraw();
        }
    }

    /// Lê o estado do navegador para a HUD e avança as animações.
    pub(super) fn sync_hud(&mut self, now: Instant) {
        if !self.tabs.is_empty() {
            self.settle_lists();
        }
        let g = self.geom();
        let infos: Vec<TabInfo> = self
            .tabs
            .iter()
            .map(|t| TabInfo {
                id: t.id,
                title: &t.title,
                host: if t.url() == HOME {
                    "rush"
                } else {
                    display_host(t.url())
                },
                loading: t.loading,
                pinned: t.pinned,
            })
            .collect();
        let tab = (!self.tabs.is_empty()).then(|| self.tabs.active());
        let input = HudInput {
            tabs: &infos,
            active: self.tabs.active_index(),
            can_back: tab.is_some_and(|t| t.history.can_back()),
            can_forward: tab.is_some_and(|t| t.history.can_forward()),
            loading: tab.is_some_and(|t| t.loading),
            bookmarked: tab.is_some_and(|t| self.is_bookmarked(t.url())),
            shielded: tab.is_some_and(|t| crate::adblock::active_on(t.url())),
            sidebar_open: !self.compact,
            peek: self.peeking(),
            geom: &g,
            downloads: self.download_progress(),
        };
        let maximized =
            self.fullscreen.is_some() || self.win.as_ref().is_some_and(|w| w.window.is_maximized());
        self.ui_anim.set_window(self.top.open, maximized);
        self.ui_anim.sync(&input, now);
        // Som das abas (a HUD cria o estado das abas novas sem ele).
        for t in self.tabs.iter() {
            self.ui_anim.set_tab_audio(t.id, t.audible, t.muted);
        }
    }

    /// Voltar, avançar, recarregar/parar, página inicial (se ligada) e o
    /// botão da barra lateral.
    pub(super) fn paint_nav_buttons(&self, p: &mut Painter, g: &Geom, now: Instant) {
        let th = self.cfg.theme;
        let tab = (!self.tabs.is_empty()).then(|| self.tabs.active());
        let can_back = tab.is_some_and(|t| t.history.can_back());
        let can_fwd = tab.is_some_and(|t| t.history.can_forward());
        let off = Color::rgba(th.dim.r, th.dim.g, th.dim.b, 90);
        let h = &self.ui_anim;
        icons::draw_button(
            p,
            Icon::Back,
            g.back,
            18.0,
            if can_back { th.text } else { off },
            &h.back.state(now),
            now,
        );
        icons::draw_button(
            p,
            Icon::Forward,
            g.forward,
            18.0,
            if can_fwd { th.text } else { off },
            &h.forward.state(now),
            now,
        );
        icons::draw_button(
            p,
            Icon::Reload,
            g.reload,
            18.0,
            th.text,
            &h.reload.state(now),
            now,
        );
        if let Some(r) = g.home {
            icons::draw_button(p, Icon::Home, r, 18.0, th.text, &h.home.state(now), now);
        }
        let st = h.compact.state(now);
        let col = crate::ui::lerp_color(th.dim, th.text, st.hover * 0.7);
        icons::draw_button(p, Icon::Sidebar, g.compact, 18.0, col, &st, now);
    }

    /// Rodapé da barra: configurações (a engrenagem gira no hover) e
    /// downloads (a seta cai ao começar e o anel mostra o lote em
    /// andamento).
    pub(super) fn paint_footer_buttons(&self, p: &mut Painter, g: &Geom, now: Instant) {
        let th = self.cfg.theme;
        let h = &self.ui_anim;
        let ink = |st: &icons::IconState| crate::ui::lerp_color(th.dim, th.text, st.hover);
        let st = h.settings.state(now);
        icons::draw_button(p, Icon::Settings, g.settings, 18.0, ink(&st), &st, now);
        if let Some(r) = g.downloads {
            let st = h.downloads.state(now);
            let col = if st.progress.is_some() {
                th.text
            } else {
                ink(&st)
            };
            icons::draw_button(p, Icon::Download, r, 18.0, col, &st, now);
        }
    }

    /// Cadeado (HTTPS) no campo de endereço, em `x`; devolve a largura usada.
    pub(super) fn paint_lock(&self, p: &mut Painter, x: f32, cy: f32, now: Instant) -> f32 {
        let st = self.ui_anim.lock.state(now);
        icons::draw(
            p,
            Icon::Lock,
            Rect::new(x - 1.0, cy - 7.5, 15.0, 15.0),
            self.cfg.theme.secure.with_alpha(215),
            &st,
            now,
        );
        18.0
    }

    /// Estrela de favorito no campo de endereço.
    pub(super) fn paint_bookmark_star(&self, p: &mut Painter, g: &Geom, now: Instant) {
        let st = self.ui_anim.bookmark.state(now);
        icons::draw_button(
            p,
            Icon::Star,
            g.bookmark,
            17.0,
            self.cfg.theme.dim,
            &st,
            now,
        );
    }

    /// Lista de abas animada e o botão "Nova aba".
    pub(super) fn paint_tab_list(&self, p: &mut Painter, g: &Geom, now: Instant) {
        let views: Vec<TabView> = self
            .tabs
            .iter()
            .map(|t| TabView {
                title: &t.title,
                host: if t.url() == HOME {
                    "rush"
                } else {
                    display_host(t.url())
                },
                favicon: t.content.as_ref().and_then(|c| c.favicon.as_ref()),
                loading: t.loading,
                pinned: t.pinned,
                asleep: t
                    .content
                    .as_ref()
                    .is_some_and(|c| c.discarded && c.host.is_none()),
            })
            .collect();
        self.ui_anim
            .paint_tabs(p, g, &views, self.tabs.active_index(), now);
    }

    /// Ícones da barra de busca (lupa, anterior, próximo, fechar).
    pub(super) fn paint_find_icons(&self, p: &mut Painter, fb: Rect, now: Instant) {
        let th = self.cfg.theme;
        let h = &self.ui_anim;
        icons::draw(
            p,
            Icon::Search,
            Rect::new(fb.x + 10.0, fb.y + fb.h / 2.0 - 7.5, 15.0, 15.0),
            th.dim,
            &h.find_search.state(now),
            now,
        );
        let [prev, next, close] = find_bar_buttons(fb);
        icons::draw_button(
            p,
            Icon::ChevronUp,
            prev,
            16.0,
            th.text,
            &h.find_prev.state(now),
            now,
        );
        icons::draw_button(
            p,
            Icon::ChevronDown,
            next,
            16.0,
            th.text,
            &h.find_next.state(now),
            now,
        );
        icons::draw_button(
            p,
            Icon::Close,
            close,
            14.0,
            th.dim,
            &h.find_close.state(now),
            now,
        );
    }

    /// Ícone de um item do menu de contexto (a linha já foi desenhada).
    pub(super) fn paint_menu_icon(
        &self,
        p: &mut Painter,
        row: Rect,
        i: usize,
        icon: Icon,
        color: Color,
        now: Instant,
    ) {
        let st = self
            .ui_anim
            .menu
            .get(i)
            .map(|a| a.state(now))
            .unwrap_or_default();
        icons::draw(
            p,
            icon,
            Rect::new(row.x + 9.0, row.y + row.h / 2.0 - 8.0, 16.0, 16.0),
            color,
            &st,
            now,
        );
    }
}

impl App {
    /// Ação de atalho (tabela remapeável das configurações) que equivale a
    /// um botão da HUD: o botão "afunda" rapidamente, como se fosse
    /// clicado. O recarregar ainda dá uma volta.
    pub(super) fn tap_for_action(&mut self, a: Action) {
        let t = match a {
            Action::Back => Target::Back,
            Action::Forward => Target::Forward,
            Action::Reload => Target::Reload,
            Action::Bookmark => Target::Bookmark,
            Action::ToggleCompact => Target::Compact,
            Action::NewTab => Target::NewTab,
            Action::Home => Target::Home,
            Action::Settings => Target::Settings,
            _ => return,
        };
        self.tap_target(t);
        if a == Action::Reload {
            self.ui_anim.trigger_reload_spin();
        }
    }

    /// Aperto curto num botão da HUD (atalhos e teclas de mídia).
    pub(super) fn tap_target(&mut self, t: Target) {
        self.ui_anim.tap(t, Instant::now());
        self.request_frame();
    }

    /// Downloads em andamento: fração dos bytes já recebidos (`None`:
    /// nenhum; tamanho desconhecido conta só o que já chegou).
    pub(super) fn download_progress(&self) -> Option<f32> {
        crate::downloads::lock()
            .active_progress()
            .map(|(frac, _)| frac.unwrap_or(0.05))
    }
}
