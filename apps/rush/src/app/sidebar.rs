//! Barra lateral do dia a dia: abas fixadas (só o ícone, no topo), abas do
//! espaço de trabalho atual, arrastar e soltar (fixa e solta pelo
//! arrasto), menu de contexto da aba, seção de favoritos, troca de espaço
//! de trabalho e os botões de histórico e favoritos no rodapé (ao lado das
//! configurações e dos downloads da HUD).
//!
//! As abas são pintadas e animadas pela HUD (`hud.rs`); aqui só a posição de
//! cada uma ([`App::layout_tabs`]), os alvos e o arrasto.

use super::field::Field;
use super::panels::{folder_icon, MenuAction, MenuItem, TabDrag};
use super::*;
use crate::bookmarks;
use crate::icons::IconState;
use crate::strip::{self, Area, Slot, PIN_GAP};

/// Alvos próprios da barra lateral (dentro de `Hit::Extra`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum XHit {
    /// Cadeado do campo de endereço (painel do site).
    SiteInfo,
    /// Ícone de som de uma aba (silencia).
    TabAudio(usize),
    /// Título da seção de favoritos (abre o gerenciador).
    BookmarksHeader,
    /// Favorito ou pasta da barra.
    Bookmark(u64),
    Workspace(u64),
    /// Nome do espaço atual (abre o menu dele).
    WorkspaceName,
    WorkspaceAdd,
    /// Rodapé: 0 histórico, 1 favoritos, 2 captura de tela.
    Shortcut(u8),
    /// Os três pontos, no canto do rodapé.
    MainMenu,
}

/// Onde a aba arrastada cai.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Drop {
    pub pin: bool,
    /// Antes desta aba; `None` é o fim da região.
    pub before: Option<TabId>,
    /// Marca de inserção.
    pub mark: Rect,
}

/// Retângulos da parte de baixo da barra.
pub(super) struct Side {
    pub bm: Option<strip::Marks>,
    pub bm_items: Vec<(Rect, u64)>,
    pub ws: Vec<(Rect, u64)>,
    pub ws_add: Rect,
    pub ws_label: Rect,
    /// Histórico, favoritos e captura de tela, no rodapé.
    pub shortcuts: [Rect; 3],
    pub menu: Rect,
}

impl App {
    /// Reescreve as abas da geometria: fixadas em grade de ícones, depois
    /// as do espaço atual. `g.tabs[i]` segue o índice da lista inteira
    /// (abas de outros espaços ficam com retângulo vazio).
    pub(super) fn layout_tabs(&self, g: &mut Geom) {
        let group = self.tabs.group();
        let slots: Vec<Slot> = self
            .tabs
            .iter()
            .map(|t| match t {
                t if t.pinned => Slot::Pinned,
                t if t.group == group => Slot::Row,
                _ => Slot::Away,
            })
            .collect();
        let l = strip::layout(&slots, &list_area(g), self.ui_anim.tabs_scroll.value);
        g.tabs = l.tabs;
        g.split = l.split;
        g.list_end = l.end;
        g.new_tab = l.new_tab;
        g.dock = l.dock;
        g.strip = l.strip;
    }

    /// Antes de cada quadro: a aba ativada entra na vista, o arrasto perto
    /// da borda puxa a lista e a rolagem não passa do fim.
    pub(super) fn settle_lists(&mut self) {
        let g = self.geom();
        let moving = std::mem::take(&mut self.x.rehover) || self.ui_anim.is_scrolling();
        let group = self.tabs.group();
        let last = std::mem::replace(&mut self.x.scroll_group, group);
        if last != group {
            // Cada espaço lembra onde a lista dele estava.
            let old = self.ui_anim.tabs_scroll.target;
            self.x.scrolls.insert(last, old);
            let to = self.x.scrolls.get(&group).copied().unwrap_or(0.0);
            self.ui_anim.tabs_scroll.snap(to);
            self.x.reveal = true;
            return self.settle_lists();
        }
        let mut to = self.ui_anim.tabs_scroll.target;
        match g.strip {
            Some(s) => {
                if std::mem::take(&mut self.x.reveal) {
                    let i = self.tabs.active_index();
                    let shown = g.tab_view(self.tabs.active().pinned).is_some();
                    if let Some(r) = g.tabs.get(i).filter(|_| shown) {
                        to = s.reveal(*r);
                    }
                }
                let pull = match &self.x.drag {
                    Some(d) if d.active && !self.drag_is_out() => s.edge_pull(self.mouse.1),
                    _ => 0.0,
                };
                to = (to + pull * 9.0).clamp(0.0, s.max());
            }
            None => {
                self.x.reveal = false;
                to = 0.0;
            }
        }
        self.ui_anim.tabs_scroll.set(to);
        if g.strip.is_none() {
            self.ui_anim.tabs_scroll.snap(0.0);
        }
        let max = self.side(&g).bm.map_or(0.0, |m| m.list.max());
        let marks = &mut self.ui_anim.marks_scroll;
        marks.set(marks.target.clamp(0.0, max));
        if !moving {
            return;
        }
        // A lista andou debaixo do ponteiro parado.
        let (x, y) = self.mouse;
        if self.x.drag.as_ref().is_some_and(|d| d.active) {
            self.drag_move(x, y);
        } else if g.panel.is_some_and(|p| p.contains(x, y)) {
            let hit = self.hit(x, y);
            if hit != self.hover {
                self.hover = hit;
                self.update_cursor();
            }
        }
    }

    /// Roda do mouse sobre as abas ou os favoritos.
    pub(super) fn sidebar_wheel(&mut self, dy: f32, smooth: bool) -> bool {
        let (x, y) = self.mouse;
        let g = self.geom();
        if !g.panel.is_some_and(|p| p.contains(x, y)) {
            return false;
        }
        if self.x.menu.is_some() {
            return true;
        }
        // Um "dente" (100 px na página) anda pouco mais de duas abas.
        let dy = if smooth { dy * 0.8 } else { dy };
        let marks = self.side(&g).bm.map(|m| m.list);
        let (spring, max) = match (marks, g.strip) {
            (Some(m), _) if m.view.contains(x, y) => (&mut self.ui_anim.marks_scroll, m.max()),
            (_, Some(s)) if y >= g.url.bottom() && y < g.new_tab.bottom() => {
                (&mut self.ui_anim.tabs_scroll, s.max())
            }
            _ => return true,
        };
        let to = (spring.target + dy).clamp(0.0, max);
        if smooth {
            spring.set(to);
        } else {
            spring.snap(to);
        }
        self.x.rehover = true;
        self.redraw();
        true
    }

    pub(super) fn side(&self, g: &Geom) -> Side {
        let left = g.url.x;
        let iw = g.url.w;
        // Rodapé: depois das configurações e dos downloads da HUD.
        let after = g.downloads.unwrap_or(g.settings);
        let shortcuts = [0, 1, 2]
            .map(|i| Rect::new(after.right() + 2.0 + i as f32 * 30.0, after.y, 28.0, 28.0));
        let ws_y = ws_top(g);
        let ws_add = Rect::new(left + iw - 28.0, ws_y, 28.0, 28.0);
        let mut ws = Vec::new();
        let max_dots = ((iw - 120.0) / 22.0).max(1.0) as usize;
        for (k, w) in self.x.ws.list.iter().take(max_dots).enumerate() {
            ws.push((Rect::new(left + k as f32 * 22.0, ws_y, 22.0, 28.0), w.id));
        }
        let label_x = left + ws.len() as f32 * 22.0 + 6.0;
        let ws_label = Rect::new(label_x, ws_y, (ws_add.x - label_x - 4.0).max(0.0), 28.0);
        // Favoritos entre a lista de abas e os espaços.
        let bm = strip::marks(g.new_tab, &list_area(g), self.ui_anim.marks_scroll.value);
        let bm_items = bm.as_ref().map_or(Vec::new(), |m| {
            let b = bookmarks::lock();
            let bar = b.bar();
            m.rows
                .iter()
                .filter_map(|(i, r)| Some((*r, bar.get(*i)?.id)))
                .collect()
        });
        Side {
            bm,
            bm_items,
            ws,
            ws_add,
            ws_label,
            shortcuts,
            menu: Rect::new(left + iw - 28.0, after.y, 28.0, 28.0),
        }
    }

    /// Alvo nas abas: `Hit::Tab`, `Hit::TabClose` ou o ícone de som.
    pub(super) fn tab_hit(&self, g: &Geom, x: f32, y: f32) -> Option<Hit> {
        for (i, (t, r)) in self.tabs.iter().zip(g.tabs.iter()).enumerate() {
            let shown = g.tab_view(t.pinned).map_or(true, |v| v.contains(x, y));
            if r.h <= 0.0 || !shown || !r.contains(x, y) {
                continue;
            }
            if t.pinned {
                return Some(Hit::Tab(i));
            }
            if hud::Hud::tab_close_rect(*r).contains(x, y) {
                return Some(Hit::TabClose(i));
            }
            if (t.audible || t.muted) && hud::Hud::tab_audio_rect(*r).contains(x, y) {
                return Some(Hit::Extra(XHit::TabAudio(i)));
            }
            return Some(Hit::Tab(i));
        }
        None
    }

    /// Cadeado (ou aviso de "não seguro") no campo de endereço.
    pub(super) fn lock_rect(&self, g: &Geom) -> Option<Rect> {
        if self.url_focus || self.tabs.is_empty() {
            return None;
        }
        let u = self.tabs.active().url();
        (u.starts_with("https://") || u.starts_with("http://"))
            .then(|| Rect::new(g.url.x + 4.0, g.url.y + 6.0, 24.0, g.url.h - 12.0))
    }

    /// Põe a aba `i` à vista na lista, já no lugar.
    pub(super) fn reveal_tab(&mut self, i: usize) {
        let g = self.geom();
        let pinned = self.tabs.at(i).is_some_and(|t| t.pinned);
        if let (Some(s), Some(r), Some(_)) = (g.strip, g.tabs.get(i), g.tab_view(pinned)) {
            self.ui_anim.tabs_scroll.snap(s.reveal(*r));
        }
    }

    /// Alvos da barra lateral fora das abas.
    pub(super) fn side_hit(&self, g: &Geom, x: f32, y: f32) -> Option<XHit> {
        if self.lock_rect(g).is_some_and(|r| r.contains(x, y)) {
            return Some(XHit::SiteInfo);
        }
        let side = self.side(g);
        if let Some(m) = &side.bm {
            if m.header.contains(x, y) {
                return Some(XHit::BookmarksHeader);
            }
            let mut rows = side.bm_items.iter();
            if let Some((_, id)) = rows.find(|(r, _)| r.contains(x, y)) {
                if m.list.view.contains(x, y) {
                    return Some(XHit::Bookmark(*id));
                }
            }
        }
        if let Some((_, id)) = side.ws.iter().find(|(r, _)| r.contains(x, y)) {
            return Some(XHit::Workspace(*id));
        }
        if side.ws_label.contains(x, y) {
            return Some(XHit::WorkspaceName);
        }
        if side.ws_add.contains(x, y) {
            return Some(XHit::WorkspaceAdd);
        }
        if side.menu.contains(x, y) {
            return Some(XHit::MainMenu);
        }
        side.shortcuts
            .iter()
            .position(|r| r.contains(x, y))
            .map(|i| XHit::Shortcut(i as u8))
    }

    // ============================================================ cliques

    pub(super) fn sidebar_click(&mut self, button: MouseButton) -> bool {
        let (x, y) = self.mouse;
        let hit = self.hit(x, y);
        match (button, hit) {
            (MouseButton::Left, Hit::Tab(i)) => {
                // Começa um possível arrasto (a ativação segue normalmente).
                if let Some(t) = self.tabs.at(i) {
                    self.x.drag = Some(TabDrag {
                        id: t.id,
                        from: (x, y),
                        active: false,
                        target: None,
                    });
                }
                false
            }
            (
                MouseButton::Right,
                Hit::Tab(i) | Hit::TabClose(i) | Hit::Extra(XHit::TabAudio(i)),
            ) => {
                self.tab_menu(i, x, y);
                true
            }
            (MouseButton::Left, Hit::Extra(h)) => {
                self.side_click(h);
                true
            }
            (MouseButton::Middle, Hit::Extra(XHit::Bookmark(id))) => {
                let url = bookmarks::lock()
                    .get(id)
                    .and_then(|n| n.url().map(str::to_string));
                if let Some(u) = url {
                    self.new_background_tab(u);
                }
                true
            }
            (MouseButton::Right, Hit::Extra(XHit::Bookmark(id))) => {
                self.bookmark_menu(id, x, y);
                true
            }
            (MouseButton::Right, Hit::Extra(XHit::Workspace(id))) => {
                self.workspace_menu(id, x, y);
                true
            }
            (_, Hit::Extra(_)) => true,
            _ => false,
        }
    }

    fn side_click(&mut self, h: XHit) {
        match h {
            XHit::SiteInfo => self.toggle_site_panel(),
            XHit::TabAudio(i) => {
                if let Some(id) = self.tabs.at(i).map(|t| t.id) {
                    self.toggle_mute(id);
                }
            }
            XHit::BookmarksHeader => self.open_internal("about:bookmarks"),
            XHit::Bookmark(id) => {
                let (url, folder) = {
                    let b = bookmarks::lock();
                    match b.get(id) {
                        Some(n) => (n.url().map(str::to_string), n.is_folder()),
                        None => (None, false),
                    }
                };
                if let Some(u) = url {
                    if self.mods.control_key() {
                        self.new_background_tab(u);
                    } else {
                        self.navigate(u);
                        self.blur_url();
                    }
                } else if folder {
                    let g = self.geom();
                    let r = self
                        .side(&g)
                        .bm_items
                        .iter()
                        .find(|(_, b)| *b == id)
                        .map(|(r, _)| *r);
                    if let Some(r) = r {
                        self.folder_menu(id, r.right() - 30.0, r.y);
                    }
                }
            }
            XHit::Workspace(id) => self.switch_workspace(id),
            XHit::WorkspaceName => {
                let r = self.side(&self.geom()).ws_label;
                self.workspace_menu(self.tabs.group(), r.x, r.y);
            }
            XHit::WorkspaceAdd => {
                let id = self.x.ws.add("");
                self.cfg.mark_session();
                self.switch_workspace(id);
                let name = self
                    .x
                    .ws
                    .get(id)
                    .map(|w| w.name.clone())
                    .unwrap_or_default();
                self.close_panels();
                self.x.ws_rename = Some((id, Field::selected(&name)));
            }
            XHit::MainMenu => {
                let r = self.side(&self.geom()).menu;
                self.open_main_menu(Some((r.x, r.y)));
            }
            XHit::Shortcut(0) => self.open_internal("about:history"),
            XHit::Shortcut(1) => self.open_internal("about:bookmarks"),
            XHit::Shortcut(_) => self.toggle_shot(),
        }
        self.redraw();
    }

    /// Abre uma página interna: reaproveita a aba que já a mostra.
    pub(super) fn open_internal(&mut self, url: &str) {
        if self.goes_to_normal(url) {
            return;
        }
        let base = url.split('#').next().unwrap_or(url);
        let found = self.tabs.visible_indices().into_iter().find(|&i| {
            self.tabs
                .at(i)
                .is_some_and(|t| t.url().split('#').next() == Some(base))
        });
        match found {
            Some(i) => {
                self.tabs.activate(i);
                self.after_switch();
                if url != base {
                    self.navigate(url.to_string());
                }
            }
            None => self.new_tab(url, false),
        }
        self.blur_url();
    }

    /// Configurações e favoritos são do perfil: pedidos numa janela
    /// privada, abrem numa normal.
    pub(super) fn goes_to_normal(&self, url: &str) -> bool {
        let page = url.split(['#', '?']).next().unwrap_or(url);
        let theirs = matches!(page, "about:settings" | "about:bookmarks" | "about:welcome");
        if !theirs || !crate::profile::is_private() {
            return false;
        }
        self.shared
            .ask(windows::Request::Normal(crate::launch::Launch {
                urls: vec![url.to_string()],
                ..Default::default()
            }));
        true
    }

    // ============================================================ menus

    fn tab_menu(&mut self, i: usize, x: f32, y: f32) {
        let Some(t) = self.tabs.at(i) else { return };
        let id = t.id;
        let pinned = t.pinned;
        let muted = t.muted;
        let group = t.group;
        let url = t.url().to_string();
        let item = |label: &str, a: MenuAction| MenuItem {
            label: label.to_string(),
            action: Some(a),
        };
        let mut items = vec![
            item("Recarregar", MenuAction::Reload(id)),
            item("Duplicar", MenuAction::Duplicate(id)),
            item(
                if pinned { "Desafixar" } else { "Fixar aba" },
                MenuAction::Pin(id, !pinned),
            ),
            item(
                if muted {
                    "Reativar som"
                } else {
                    "Silenciar aba"
                },
                MenuAction::Mute(id),
            ),
        ];
        if self.can_nap(id) {
            items.push(item("Adormecer aba", MenuAction::Nap(id)));
        }
        if !crate::sleep::site_of(&url).is_empty() {
            let kept = crate::sleep::never(&self.cfg.s.performance.never_sleep, &url);
            items.push(item(
                if kept {
                    "Deixar este site adormecer"
                } else {
                    "Nunca adormecer este site"
                },
                MenuAction::NeverSleep(id),
            ));
        }
        items.push(sep());
        for w in &self.x.ws.list {
            if w.id != group || pinned {
                items.push(item(
                    &format!("Mover para {}", w.name),
                    MenuAction::MoveTo(id, w.id),
                ));
            }
        }
        items.push(item("Mover para novo espaço", MenuAction::MoveToNew(id)));
        if self.tabs.len() > 1 {
            items.push(item("Mover para nova janela", MenuAction::Detach(id)));
        }
        let me = self.win.as_ref().map(|w| w.window.id());
        for w in self.shared.list.borrow().iter().take(6) {
            if Some(w.id) != me {
                let title: String = w.title.chars().take(22).collect();
                items.push(item(
                    &format!("Mover para “{title}”"),
                    MenuAction::ToWindow(id, w.id),
                ));
            }
        }
        items.push(sep());
        items.push(item("Fechar outras abas", MenuAction::CloseOthers(id)));
        items.push(item("Fechar abas abaixo", MenuAction::CloseBelow(id)));
        items.push(item("Fechar aba", MenuAction::Close(id)));
        self.open_menu(x, y, items);
    }

    fn bookmark_menu(&mut self, id: u64, x: f32, y: f32) {
        let (url, folder) = {
            let b = bookmarks::lock();
            match b.get(id) {
                Some(n) => (n.url().map(str::to_string), n.is_folder()),
                None => return,
            }
        };
        let item = |label: &str, a: MenuAction| MenuItem {
            label: label.to_string(),
            action: Some(a),
        };
        let mut items = Vec::new();
        if let Some(u) = url {
            items.push(item("Abrir", MenuAction::Open(u.clone(), false)));
            items.push(item("Abrir em nova aba", MenuAction::Open(u, true)));
        } else if folder {
            items.push(item(
                "Abrir pasta",
                MenuAction::Open(format!("#folder{id}"), false),
            ));
        }
        items.push(item(
            "Editar no gerenciador",
            MenuAction::Open("about:bookmarks".into(), false),
        ));
        items.push(sep());
        items.push(item("Remover", MenuAction::RemoveBookmark(id)));
        self.open_menu(x, y, items);
    }

    fn folder_menu(&mut self, id: u64, x: f32, y: f32) {
        let mut items: Vec<MenuItem> = {
            let b = bookmarks::lock();
            let Some(f) = b.get(id) else { return };
            f.children()
                .iter()
                .filter_map(|c| {
                    let u = c.url()?;
                    let label = if c.title.is_empty() {
                        u.to_string()
                    } else {
                        c.title.clone()
                    };
                    Some(MenuItem {
                        label,
                        action: Some(MenuAction::Open(u.to_string(), false)),
                    })
                })
                .take(14)
                .collect()
        };
        if items.is_empty() {
            items.push(MenuItem {
                label: "Pasta vazia".into(),
                action: None,
            });
        }
        items.push(sep());
        items.push(MenuItem {
            label: "Abrir o gerenciador".into(),
            action: Some(MenuAction::Open("about:bookmarks".into(), false)),
        });
        self.open_menu(x, y, items);
    }

    fn workspace_menu(&mut self, id: u64, x: f32, y: f32) {
        let item = |label: &str, a: MenuAction| MenuItem {
            label: label.to_string(),
            action: Some(a),
        };
        let mut items = vec![
            item("Renomear", MenuAction::RenameWorkspace(id)),
            item("Trocar cor", MenuAction::ColorWorkspace(id)),
            item("Novo espaço", MenuAction::NewWorkspace),
        ];
        if self.x.ws.list.len() > 1 {
            items.push(sep());
            items.push(item("Apagar espaço", MenuAction::DeleteWorkspace(id)));
        }
        self.open_menu(x, y - items.len() as f32 * 30.0, items);
    }

    pub(super) fn run_menu_action(&mut self, a: MenuAction) {
        match a {
            MenuAction::Reload(id) => self.reload_tab(id),
            MenuAction::Duplicate(id) => {
                let Some(i) = self.tabs.index_of(id) else {
                    return;
                };
                let url = self.tabs.active().url().to_string();
                let url = self.tabs.at(i).map(|t| t.url().to_string()).unwrap_or(url);
                self.tabs.activate(i);
                self.new_tab(&url, false);
                self.blur_url();
            }
            MenuAction::Pin(id, on) => {
                self.tabs.set_pinned(id, on);
                self.cfg.mark_session();
            }
            MenuAction::Mute(id) => self.toggle_mute(id),
            MenuAction::Nap(id) => self.nap(id),
            MenuAction::NeverSleep(id) => self.toggle_never_sleep(id),
            MenuAction::MoveTo(id, g) => self.move_tab_to_group(id, g),
            MenuAction::MoveToNew(id) => {
                let g = self.x.ws.add("");
                self.move_tab_to_group(id, g);
                self.switch_workspace(g);
                if let Some(i) = self.tabs.index_of(id) {
                    self.tabs.activate(i);
                    self.after_switch();
                }
            }
            MenuAction::CloseOthers(id) => {
                let others: Vec<TabId> = self
                    .tabs
                    .visible_indices()
                    .into_iter()
                    .filter_map(|i| self.tabs.at(i))
                    .filter(|t| t.id != id && !t.pinned)
                    .map(|t| t.id)
                    .collect();
                if let Some(i) = self.tabs.index_of(id) {
                    self.tabs.activate(i);
                }
                self.close_ids(&others);
            }
            MenuAction::CloseBelow(id) => {
                let vis = self.tabs.visible_indices();
                let Some(pos) = self.tabs.index_of(id) else {
                    return;
                };
                let below: Vec<TabId> = vis
                    .into_iter()
                    .filter(|&i| i > pos)
                    .filter_map(|i| self.tabs.at(i))
                    .filter(|t| !t.pinned)
                    .map(|t| t.id)
                    .collect();
                self.close_ids(&below);
            }
            MenuAction::Close(id) => {
                if let Some(i) = self.tabs.index_of(id) {
                    self.close_tab(i);
                }
            }
            MenuAction::NewWorkspace => self.side_click(XHit::WorkspaceAdd),
            MenuAction::RenameWorkspace(id) => {
                let name = self
                    .x
                    .ws
                    .get(id)
                    .map(|w| w.name.clone())
                    .unwrap_or_default();
                self.x.ws_rename = Some((id, Field::selected(&name)));
            }
            MenuAction::ColorWorkspace(id) => {
                self.x.ws.cycle_color(id);
                self.cfg.mark_session();
            }
            MenuAction::DeleteWorkspace(id) => self.delete_workspace(id),
            MenuAction::Detach(tab) => self.shared.ask(windows::Request::Detach { tab, at: None }),
            MenuAction::ToWindow(tab, to) => self.shared.ask(windows::Request::MoveTab { tab, to }),
            MenuAction::Act(a) => self.run_action(a),
            MenuAction::Ctx(a) => self.run_ctx_action(a),
            MenuAction::Quit => self.shared.ask(windows::Request::Quit),
            MenuAction::RemoveBookmark(id) => {
                bookmarks::lock().remove(id);
                crate::notify::send(crate::notify::Notice::Bookmarks);
            }
            MenuAction::Open(url, new_tab) => {
                if let Some(f) = url
                    .strip_prefix("#folder")
                    .and_then(|s| s.parse::<u64>().ok())
                {
                    let (x, y) = self.mouse;
                    self.folder_menu(f, x, y);
                    return;
                }
                if internal_api_page(&url) {
                    self.open_internal(&url);
                } else if new_tab {
                    self.new_background_tab(url);
                } else {
                    self.navigate(url);
                    self.blur_url();
                }
            }
        }
        self.redraw();
    }

    fn close_ids(&mut self, ids: &[TabId]) {
        for id in ids {
            if let Some(i) = self.tabs.index_of(*id) {
                self.close_tab(i);
            }
        }
    }

    // ============================================================ espaços

    pub(super) fn switch_workspace(&mut self, g: u64) {
        if self.x.ws.get(g).is_none() {
            return;
        }
        self.x.ws.active = g;
        self.cfg.mark_session();
        if !self.tabs.switch_group(g) {
            self.new_tab(HOME, true);
            return;
        }
        self.after_switch();
    }

    pub(super) fn cycle_workspace(&mut self, step: isize) {
        let ws = &self.x.ws.list;
        let n = ws.len() as isize;
        if n < 2 {
            return;
        }
        let cur = self.x.ws.index_of(self.tabs.group()).unwrap_or(0) as isize;
        let next = ws[(cur + step).rem_euclid(n) as usize].id;
        self.switch_workspace(next);
    }

    fn move_tab_to_group(&mut self, id: TabId, g: u64) {
        self.tabs.set_group(id, g);
        self.cfg.mark_session();
        if self.tabs.visible_indices().is_empty() {
            self.new_tab(HOME, true);
        } else {
            self.after_switch();
        }
    }

    fn delete_workspace(&mut self, id: u64) {
        let Some(heir) = self.x.ws.remove(id) else {
            return;
        };
        let moving: Vec<TabId> = self
            .tabs
            .iter()
            .filter(|t| t.group == id && !t.pinned)
            .map(|t| t.id)
            .collect();
        for t in moving {
            self.tabs.set_group(t, heir);
        }
        self.cfg.mark_session();
        if self.tabs.group() == id {
            self.switch_workspace(heir);
        }
    }

    pub(super) fn commit_ws_rename(&mut self) {
        if let Some((id, f)) = self.x.ws_rename.take() {
            self.x.ws.rename(id, &f.text);
            self.cfg.mark_session();
        }
        self.redraw();
    }

    // ============================================================ arrasto

    pub(super) fn drag_move(&mut self, x: f32, y: f32) -> bool {
        let Some(d) = &self.x.drag else { return false };
        let (fx, fy) = d.from;
        if !d.active && (x - fx).abs() + (y - fy).abs() < 6.0 {
            return false;
        }
        let g = self.geom();
        let id = d.id;
        let target = self.drop_target(&g, x, y, id);
        if let Some(d) = self.x.drag.as_mut() {
            d.active = true;
            d.target = target;
        }
        if self.mouse_in_page {
            self.mouse_in_page = false;
            self.send_input(InputEvent::MouseLeave, false);
        }
        self.redraw();
        true
    }

    /// Soltou o botão: aplica o arrasto (se houve).
    pub(super) fn drag_release(&mut self) -> bool {
        let Some(d) = self.x.drag.take() else {
            return false;
        };
        if !d.active {
            return false;
        }
        if let Some(t) = d.target {
            let was = self.tabs.get(d.id).is_some_and(|x| x.pinned);
            if was != t.pin {
                self.tabs.set_pinned(d.id, t.pin);
            }
            let to = match t.before.and_then(|b| self.tabs.index_of(b)) {
                Some(bi) => {
                    let from = self.tabs.index_of(d.id).unwrap_or(0);
                    if from < bi {
                        bi - 1
                    } else {
                        bi
                    }
                }
                None if t.pin => self.tabs.pinned_count(),
                None => self.tabs.len(),
            };
            self.tabs.move_tab(d.id, to);
            self.cfg.mark_session();
        } else if self.drag_is_out() {
            // Fora da barra: vai para a janela debaixo do ponteiro ou ganha
            // a própria.
            let (x, y) = self.mouse;
            self.shared.ask(windows::Request::Detach {
                tab: d.id,
                at: self.logical_to_screen(x, y),
            });
        }
        self.redraw();
        true
    }

    /// O ponteiro está longe o bastante da barra para a aba sair dela?
    fn drag_is_out(&self) -> bool {
        let (x, y) = self.mouse;
        let g = self.geom();
        let far = g.panel.map_or(true, |p| {
            let dx = (p.x - x).max(x - p.right());
            let dy = (p.y - y).max(y - p.bottom());
            dx.max(dy) > 24.0
        });
        far && !self.popup
    }

    /// Onde a aba `drag` cairia na barra, solta em (x, y).
    pub(super) fn drop_target(&self, g: &Geom, x: f32, y: f32, drag: TabId) -> Option<Drop> {
        let panel = g.panel?;
        if !panel.contains(x, y) {
            return None;
        }
        let split = g.split;
        // Fora da faixa que rola não há onde soltar: vale a beirada dela.
        let y = g.strip.map_or(y, |s| match s.view {
            v if s.pins || y >= v.y => y.clamp(v.y, v.bottom() - 1.0),
            _ => y,
        });
        let pin_zone = y < split - 2.0 || (self.tabs.pinned_count() == 0 && y < split + 6.0);
        if pin_zone {
            // Grade de fixadas: antes da primeira cujo centro está depois do mouse.
            let mut before = None;
            let mut mark = None;
            for (t, r) in self.tabs.iter().zip(g.tabs.iter()) {
                if !t.pinned {
                    continue;
                }
                let row_hit = y < r.bottom() + PIN_GAP / 2.0;
                if row_hit && (y < r.y || x < r.x + r.w / 2.0) {
                    before = Some(t.id);
                    mark = Some(Rect::new(r.x - 4.0, r.y, 2.0, r.h));
                    break;
                }
            }
            let mark = mark.unwrap_or_else(|| {
                let last = self
                    .tabs
                    .iter()
                    .zip(g.tabs.iter())
                    .filter(|(t, _)| t.pinned && t.id != drag)
                    .map(|(_, r)| *r)
                    .last();
                match last {
                    Some(r) => Rect::new(r.right() + 2.0, r.y, 2.0, r.h),
                    None => Rect::new(g.url.x, split - 4.0, g.url.w, 2.0),
                }
            });
            return Some(Drop {
                pin: true,
                before,
                mark,
            });
        }
        let group = self.tabs.group();
        let mark_at = |y: f32| {
            let y = g
                .strip
                .map_or(y, |s| y.clamp(s.view.y, s.view.bottom() - 2.0));
            Rect::new(g.new_tab.x + 6.0, y, g.new_tab.w - 12.0, 2.0)
        };
        for (t, r) in self.tabs.iter().zip(g.tabs.iter()) {
            if t.pinned || t.group != group {
                continue;
            }
            if y < r.y + r.h / 2.0 {
                return Some(Drop {
                    pin: false,
                    before: Some(t.id),
                    mark: mark_at(r.y - 2.0),
                });
            }
        }
        Some(Drop {
            pin: false,
            before: None,
            mark: mark_at(g.list_end - 2.0),
        })
    }

    // ============================================================ desenho

    /// Arrasto de aba: marca de inserção e a aba "na mão" (as abas em si
    /// são da HUD).
    pub(super) fn paint_tab_drag(&self, p: &mut Painter, g: &Geom) {
        let th = self.cfg.theme;
        // Divisa entre fixadas e comuns.
        if self.tabs.pinned_count() > 0 {
            let y = g.split - 3.0;
            if g.tab_view(true).map_or(true, |v| v.contains(v.x + 1.0, y)) {
                p.rect(Rect::new(g.url.x + 8.0, y, g.url.w - 16.0, 1.0), th.outline);
            }
        }
        let Some(d) = self.x.drag.as_ref().filter(|d| d.active) else {
            return;
        };
        if let Some(t) = d.target {
            p.rrect(t.mark, 1.0, th.accent);
        }
        if let Some(tab) = self.tabs.get(d.id) {
            let (mx, my) = self.mouse;
            let r = Rect::new(mx - 60.0, my - 15.0, 170.0, 30.0);
            super::panels::panel_bg(p, r, 9.0);
            self.paint_favicon(p, tab, r.x + 9.0, r.y + 15.0);
            let f = g.m.font(12.5);
            let title = p.ellipsize(&tab.title, f, r.w - 40.0);
            p.text_in(r, r.x + 32.0, &title, f, th.text);
            if d.target.is_none() && self.drag_is_out() && self.tabs.len() > 1 {
                let hint = "Solte para abrir em outra janela";
                let f = g.m.font(11.5);
                let r = Rect::new(r.x, r.bottom() + 4.0, 206.0, 24.0);
                super::panels::panel_bg(p, r, 7.0);
                p.text_in(r, r.x + 10.0, hint, f, th.dim);
            }
        }
    }

    fn paint_favicon(&self, p: &mut Painter, t: &rush_core::Tab<TabContent>, x: f32, cy: f32) {
        if let Some(icon) = t.content.as_ref().and_then(|c| c.favicon.as_ref()) {
            let dst = Rect::new(x * p.s, (cy - 8.0) * p.s, 16.0 * p.s, 16.0 * p.s);
            p.c.draw_image(icon, dst, dst, &Radii::default(), 1.0);
        } else {
            let host = display_host(t.url());
            ui::site_badge(
                p,
                x,
                cy,
                if t.url() == HOME || t.url().is_empty() {
                    "rush"
                } else {
                    host
                },
            );
        }
    }

    /// Favoritos, espaços de trabalho e os botões de histórico e favoritos
    /// do rodapé.
    pub(super) fn paint_side(&self, p: &mut Painter, g: &Geom, now: Instant) {
        let th = self.cfg.theme;
        let side = self.side(g);
        let small = g.m.font(11.0);
        let f = g.m.font(12.5);
        let xh = match self.hover {
            Hit::Extra(h) => Some(h),
            _ => None,
        };
        let idle = IconState::IDLE;
        // Favoritos.
        if let Some(m) = &side.bm {
            let h = m.header;
            let hov = xh == Some(XHit::BookmarksHeader);
            p.text(
                h.x + 6.0,
                h.y + 15.0,
                "FAVORITOS",
                g.m.font(10.5).bold(),
                if hov { th.text } else { th.dim },
            );
            let b = bookmarks::lock();
            if b.bar().is_empty() {
                p.text(
                    h.x + 6.0,
                    h.bottom() + 16.0,
                    "Marque páginas com a estrela",
                    small,
                    th.dim,
                );
            }
            let old = p.clip_to(m.list.view);
            for (r, id) in &side.bm_items {
                let Some(n) = b.get(*id) else { continue };
                if xh == Some(XHit::Bookmark(*id)) {
                    p.rrect(*r, 8.0, th.hover);
                }
                let cy = r.y + r.h / 2.0;
                if n.is_folder() {
                    folder_icon(p, r.x + 9.0, cy, th.dim);
                } else {
                    let host = n.url().map(display_host).unwrap_or("");
                    ui::site_badge(p, r.x + 8.0, cy, host);
                }
                let title = if n.title.is_empty() {
                    n.url().map(display_host).unwrap_or("").to_string()
                } else {
                    n.title.clone()
                };
                let t = p.ellipsize(&title, f, r.w - 40.0);
                p.text_in(*r, r.x + 32.0, &t, f, th.dim);
                if n.is_folder() {
                    let ir = Rect::new(r.right() - 22.0, cy - 7.0, 14.0, 14.0);
                    icons::draw(p, Icon::ChevronDown, ir, th.dim, &idle, now);
                }
            }
            p.unclip(old);
            ui::paint_thumb(p, &m.list, !self.ui_anim.marks_scroll.is_settled());
        }
        // Espaços de trabalho.
        let cur = self.tabs.group();
        for (r, id) in &side.ws {
            let Some(w) = self.x.ws.get(*id) else {
                continue;
            };
            let c = Color::hex(w.color);
            let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
            if *id == cur {
                p.circle(cx, cy, 7.5, c.with_alpha(60));
                p.circle(cx, cy, 4.5, c);
            } else {
                let hov = xh == Some(XHit::Workspace(*id));
                p.circle(
                    cx,
                    cy,
                    if hov { 4.5 } else { 3.5 },
                    c.with_alpha(if hov { 230 } else { 150 }),
                );
            }
        }
        if let Some(w) = self.x.ws.get(cur) {
            let t = p.ellipsize(&w.name, f, side.ws_label.w - 8.0);
            if xh == Some(XHit::WorkspaceName) {
                let w = (p.measure(&t, f) + 12.0).min(side.ws_label.w);
                p.rrect(
                    Rect::new(side.ws_label.x - 4.0, side.ws_label.y + 2.0, w, 24.0),
                    7.0,
                    th.hover,
                );
            }
            p.text_in(side.ws_label, side.ws_label.x + 2.0, &t, f, th.text);
        }
        let hov = |h: XHit| xh == Some(h);
        let state = |on: bool| IconState {
            hover: if on { 1.0 } else { 0.0 },
            ..IconState::IDLE
        };
        let add = hov(XHit::WorkspaceAdd);
        icons::draw_button(
            p,
            Icon::Plus,
            side.ws_add,
            16.0,
            if add { th.text } else { th.dim },
            &state(add),
            now,
        );
        // Rodapé: histórico, favoritos e captura de tela.
        for (i, (r, icon)) in side
            .shortcuts
            .iter()
            .zip([Icon::History, Icon::Star, Icon::Screenshot])
            .enumerate()
        {
            let on = hov(XHit::Shortcut(i as u8));
            let c = ui::lerp_color(th.dim, th.text, if on { 1.0 } else { 0.0 });
            icons::draw_button(p, icon, *r, 18.0, c, &state(on), now);
        }
        let on = hov(XHit::MainMenu);
        let c = if on { th.text } else { th.dim };
        icons::draw_button(p, Icon::Menu, side.menu, 18.0, c, &state(on), now);
    }
}

/// Espaço das abas e dos favoritos: do campo de endereço até a linha dos
/// espaços de trabalho.
fn list_area(g: &Geom) -> Area {
    Area {
        x: g.url.x,
        w: g.url.w,
        top: g.url.bottom() + 16.0,
        bottom: ws_top(g) - 10.0,
        tab_h: g.m.tab_h,
        tab_gap: g.m.tab_gap,
        marks: bookmarks::lock().bar().len(),
    }
}

/// Linha dos espaços de trabalho, acima do rodapé.
fn ws_top(g: &Geom) -> f32 {
    g.settings.y - 36.0
}

fn sep() -> MenuItem {
    MenuItem {
        label: String::new(),
        action: None,
    }
}

fn internal_api_page(url: &str) -> bool {
    crate::internal_api::is_internal(url.split('#').next().unwrap_or(url))
}
