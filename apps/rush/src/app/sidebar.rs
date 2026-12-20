//! Barra lateral do dia a dia: abas fixadas (só o ícone, no topo), abas do
//! espaço de trabalho atual com ícone de som, arrastar e soltar (fixa e
//! solta pelo arrasto), menu de contexto da aba, seção de favoritos, troca
//! de espaço de trabalho e os atalhos de histórico, favoritos e downloads
//! (com anel de progresso).

use super::panels::{folder_icon, Field, MenuAction, MenuItem, TabDrag};
use super::*;
use crate::bookmarks;
use crate::downloads;
use crate::session::SavedTab;

const TAB_H: f32 = 34.0;
const TAB_GAP: f32 = 2.0;
const PIN_H: f32 = 36.0;
const PIN_GAP: f32 = 6.0;
const PIN_COLS: usize = 5;
const BM_ROW: f32 = 28.0;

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
    WorkspaceAdd,
    /// 0 histórico, 1 favoritos, 2 downloads.
    Shortcut(u8),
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
    pub bm_header: Option<Rect>,
    pub bm_items: Vec<(Rect, u64)>,
    pub ws: Vec<(Rect, u64)>,
    pub ws_add: Rect,
    pub ws_label: Rect,
    pub shortcuts: [Rect; 3],
}

impl App {
    /// Reescreve as abas da geometria: fixadas em grade de ícones, depois
    /// as do espaço atual. `g.tabs[i]` segue o índice da lista inteira
    /// (abas de outros espaços ficam com retângulo vazio).
    pub(super) fn layout_tabs(&self, g: &mut Geom) {
        let left = g.url.x;
        let iw = g.url.w;
        let top = g.url.bottom() + 16.0;
        let n = self.tabs.len();
        let mut rects = vec![Rect::new(0.0, 0.0, 0.0, 0.0); n];
        let pw = (iw - PIN_GAP * (PIN_COLS - 1) as f32) / PIN_COLS as f32;
        let mut k = 0usize;
        let mut y = top;
        for (i, t) in self.tabs.iter().enumerate() {
            if t.pinned {
                let (row, col) = (k / PIN_COLS, k % PIN_COLS);
                rects[i] = Rect::new(
                    left + col as f32 * (pw + PIN_GAP),
                    top + row as f32 * (PIN_H + PIN_GAP),
                    pw,
                    PIN_H,
                );
                k += 1;
            }
        }
        if k > 0 {
            y = top + k.div_ceil(PIN_COLS) as f32 * (PIN_H + PIN_GAP) + 4.0;
        }
        let group = self.tabs.group();
        for (i, t) in self.tabs.iter().enumerate() {
            if !t.pinned && t.group == group {
                rects[i] = Rect::new(left, y, iw, TAB_H);
                y += TAB_H + TAB_GAP;
            }
        }
        g.tabs = rects;
        g.new_tab = Rect::new(left, y, iw, TAB_H);
    }

    /// Topo das abas comuns (a divisa com as fixadas).
    fn unpinned_top(&self, g: &Geom) -> f32 {
        let top = g.url.bottom() + 16.0;
        let k = self.tabs.pinned_count();
        if k == 0 {
            top
        } else {
            top + k.div_ceil(PIN_COLS) as f32 * (PIN_H + PIN_GAP) + 4.0
        }
    }

    pub(super) fn side(&self, g: &Geom) -> Side {
        let left = g.url.x;
        let iw = g.url.w;
        let sc_y = g.footer_y - 46.0;
        let shortcuts = [0, 1, 2].map(|i| Rect::new(left + i as f32 * 36.0, sc_y, 32.0, 30.0));
        let ws_y = sc_y - 34.0;
        let ws_add = Rect::new(left + iw - 28.0, ws_y, 28.0, 28.0);
        let mut ws = Vec::new();
        let max_dots = ((iw - 120.0) / 22.0).max(1.0) as usize;
        for (k, w) in self.x.session.workspaces.iter().take(max_dots).enumerate() {
            ws.push((Rect::new(left + k as f32 * 22.0, ws_y, 22.0, 28.0), w.id));
        }
        let label_x = left + ws.len() as f32 * 22.0 + 6.0;
        let ws_label = Rect::new(label_x, ws_y, (ws_add.x - label_x - 4.0).max(0.0), 28.0);
        // Favoritos entre a lista de abas e os espaços.
        let start = g.new_tab.bottom() + 12.0;
        let end = ws_y - 10.0;
        let mut bm_header = None;
        let mut bm_items = Vec::new();
        if end - start >= 22.0 + BM_ROW {
            let h = Rect::new(left, start, iw, 22.0);
            bm_header = Some(h);
            let fit = ((end - h.bottom()) / BM_ROW) as usize;
            let b = bookmarks::lock();
            for (k, node) in b.bar().iter().take(fit).enumerate() {
                bm_items.push((
                    Rect::new(left, h.bottom() + k as f32 * BM_ROW, iw, BM_ROW - 2.0),
                    node.id,
                ));
            }
        }
        Side {
            bm_header,
            bm_items,
            ws,
            ws_add,
            ws_label,
            shortcuts,
        }
    }

    /// Alvo nas abas: `Hit::Tab`, `Hit::TabClose` ou o ícone de som.
    pub(super) fn tab_hit(&self, g: &Geom, x: f32, y: f32) -> Option<Hit> {
        for (i, (t, r)) in self.tabs.iter().zip(g.tabs.iter()).enumerate() {
            if !r.contains(x, y) {
                continue;
            }
            if t.pinned {
                return Some(Hit::Tab(i));
            }
            let close = Rect::new(r.right() - 28.0, r.y + 5.0, 24.0, 24.0);
            if close.contains(x, y) {
                return Some(Hit::TabClose(i));
            }
            if (t.audible || t.muted) && self.audio_rect(*r).contains(x, y) {
                return Some(Hit::Extra(XHit::TabAudio(i)));
            }
            return Some(Hit::Tab(i));
        }
        None
    }

    fn audio_rect(&self, r: Rect) -> Rect {
        Rect::new(r.right() - 52.0, r.y + 7.0, 20.0, 20.0)
    }

    /// Alvos da barra lateral fora das abas.
    pub(super) fn side_hit(&self, g: &Geom, x: f32, y: f32) -> Option<XHit> {
        // Cadeado (ou aviso de "não seguro") no campo de endereço.
        if !self.url_focus && !self.tabs.is_empty() {
            let u = self.tabs.active().url();
            let lock = Rect::new(g.url.x + 4.0, g.url.y + 6.0, 24.0, g.url.h - 12.0);
            if (u.starts_with("https://") || u.starts_with("http://")) && lock.contains(x, y) {
                return Some(XHit::SiteInfo);
            }
        }
        let side = self.side(g);
        if side.bm_header.is_some_and(|r| r.contains(x, y)) {
            return Some(XHit::BookmarksHeader);
        }
        if let Some((_, id)) = side.bm_items.iter().find(|(r, _)| r.contains(x, y)) {
            return Some(XHit::Bookmark(*id));
        }
        if let Some((_, id)) = side.ws.iter().find(|(r, _)| r.contains(x, y)) {
            return Some(XHit::Workspace(*id));
        }
        if side.ws_add.contains(x, y) {
            return Some(XHit::WorkspaceAdd);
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
            XHit::WorkspaceAdd => {
                let id = self.x.session.add("");
                self.x.session_dirty = true;
                self.switch_workspace(id);
                let name = self
                    .x
                    .session
                    .get(id)
                    .map(|w| w.name.clone())
                    .unwrap_or_default();
                self.close_panels();
                self.x.ws_rename = Some((id, Field::new(&name)));
            }
            XHit::Shortcut(0) => self.open_internal("about:history"),
            XHit::Shortcut(1) => self.open_internal("about:bookmarks"),
            XHit::Shortcut(_) => {
                let open = !self.x.dl_panel;
                self.close_panels();
                self.x.dl_panel = open;
            }
        }
        self.redraw();
    }

    /// Abre uma página interna: reaproveita a aba que já a mostra.
    pub(super) fn open_internal(&mut self, url: &str) {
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

    // ============================================================ menus

    fn tab_menu(&mut self, i: usize, x: f32, y: f32) {
        let Some(t) = self.tabs.at(i) else { return };
        let id = t.id;
        let pinned = t.pinned;
        let muted = t.muted;
        let group = t.group;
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
            sep(),
        ];
        for w in &self.x.session.workspaces {
            if w.id != group || pinned {
                items.push(item(
                    &format!("Mover para {}", w.name),
                    MenuAction::MoveTo(id, w.id),
                ));
            }
        }
        items.push(item("Mover para novo espaço", MenuAction::MoveToNew(id)));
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
        if self.x.session.workspaces.len() > 1 {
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
                self.x.session_dirty = true;
            }
            MenuAction::Mute(id) => self.toggle_mute(id),
            MenuAction::MoveTo(id, g) => self.move_tab_to_group(id, g),
            MenuAction::MoveToNew(id) => {
                let g = self.x.session.add("");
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
                    .session
                    .get(id)
                    .map(|w| w.name.clone())
                    .unwrap_or_default();
                self.x.ws_rename = Some((id, Field::new(&name)));
            }
            MenuAction::ColorWorkspace(id) => {
                self.x.session.cycle_color(id);
                self.x.session_dirty = true;
            }
            MenuAction::DeleteWorkspace(id) => self.delete_workspace(id),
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
        if self.x.session.get(g).is_none() {
            return;
        }
        self.x.session.active = g;
        self.x.session_dirty = true;
        if !self.tabs.switch_group(g) {
            self.new_tab(HOME, true);
            return;
        }
        self.after_switch();
    }

    pub(super) fn cycle_workspace(&mut self, step: isize) {
        let ws = &self.x.session.workspaces;
        let n = ws.len() as isize;
        if n < 2 {
            return;
        }
        let cur = self.x.session.index_of(self.tabs.group()).unwrap_or(0) as isize;
        let next = ws[(cur + step).rem_euclid(n) as usize].id;
        self.switch_workspace(next);
    }

    fn move_tab_to_group(&mut self, id: TabId, g: u64) {
        self.tabs.set_group(id, g);
        self.x.session_dirty = true;
        if self.tabs.visible_indices().is_empty() {
            self.new_tab(HOME, true);
        } else {
            self.after_switch();
        }
    }

    fn delete_workspace(&mut self, id: u64) {
        let Some(heir) = self.x.session.remove(id) else {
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
        self.x.session_dirty = true;
        if self.tabs.group() == id {
            self.switch_workspace(heir);
        }
    }

    pub(super) fn commit_ws_rename(&mut self) {
        if let Some((id, f)) = self.x.ws_rename.take() {
            self.x.session.rename(id, &f.text);
            self.x.session_dirty = true;
        }
        self.redraw();
    }

    // ============================================================ sessão

    /// Abas guardadas voltam "dormindo" (carregam ao serem ativadas).
    /// Devolve `true` se alguma voltou no espaço atual.
    pub(super) fn restore_session(&mut self) -> bool {
        let saved: Vec<SavedTab> = self.x.session.tabs.clone();
        for s in &saved {
            let id = self.tabs.open();
            if let Some(t) = self.tabs.get_mut(id) {
                t.history.push(&s.url);
                t.title = if s.title.is_empty() {
                    display_host(&s.url).to_string()
                } else {
                    s.title.clone()
                };
                t.pinned = s.pinned;
                t.muted = s.muted;
                t.group = s.group;
                t.content = Some(TabContent {
                    host: None,
                    shown: false,
                    page_h: 0.0,
                    stats: PageStats::default(),
                    crashed: None,
                    discarded: true,
                    last_active: 0,
                    zoom: 1.0,
                    favicon: None,
                    opener: None,
                    videos: Vec::new(),
                });
            }
        }
        let active = self.x.session.active;
        if saved.is_empty() {
            return false;
        }
        self.tabs.switch_group(active)
    }

    pub(super) fn save_session(&mut self) {
        self.x.session.active = self.tabs.group();
        self.x.session.tabs = self
            .tabs
            .iter()
            .filter(|t| {
                let u = t.url();
                !u.is_empty() && u != HOME && !u.starts_with("about:rush-")
            })
            .map(|t| SavedTab {
                url: t.url().to_string(),
                title: t.title.clone(),
                pinned: t.pinned,
                group: t.group,
                muted: t.muted,
            })
            .collect();
        self.x.session.save();
        self.x.session_dirty = false;
        self.x.session_saved = Instant::now();
    }

    // ============================================================ arrasto

    pub(super) fn drag_move(&mut self, x: f32, y: f32) -> bool {
        let Some(d) = &self.x.drag else { return false };
        let (fx, fy) = d.from;
        if !d.active && (x - fx).abs() + (y - fy).abs() < 6.0 {
            return false;
        }
        let g = self.geom();
        let target = self.drop_target(&g, x, y);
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
            self.x.session_dirty = true;
        }
        self.redraw();
        true
    }

    fn drop_target(&self, g: &Geom, x: f32, y: f32) -> Option<Drop> {
        let panel = g.panel?;
        if !panel.contains(x, y) {
            return None;
        }
        let drag = self.x.drag.as_ref()?.id;
        let split = self.unpinned_top(g);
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
        for (t, r) in self.tabs.iter().zip(g.tabs.iter()) {
            if t.pinned || t.group != group {
                continue;
            }
            if y < r.y + r.h / 2.0 {
                return Some(Drop {
                    pin: false,
                    before: Some(t.id),
                    mark: Rect::new(r.x + 6.0, r.y - 2.0, r.w - 12.0, 2.0),
                });
            }
        }
        Some(Drop {
            pin: false,
            before: None,
            mark: Rect::new(
                g.new_tab.x + 6.0,
                g.new_tab.y - 2.0,
                g.new_tab.w - 12.0,
                2.0,
            ),
        })
    }

    // ============================================================ desenho

    /// Abas: fixadas em grade, depois as do espaço atual, e "Nova aba".
    pub(super) fn paint_tabs(&self, p: &mut Painter, g: &Geom) {
        let th = THEME;
        let tf = FontSpec::new(13.0);
        let active = self.tabs.active_index();
        let dragging = self.x.drag.as_ref().filter(|d| d.active).map(|d| d.id);
        let now = self.anim_clock();
        for (i, (t, r)) in self.tabs.iter().zip(g.tabs.iter()).enumerate() {
            if r.w <= 0.0 {
                continue;
            }
            let r = *r;
            let hovered = matches!(self.hover, Hit::Tab(j) | Hit::TabClose(j) if j == i)
                || self.hover == Hit::Extra(XHit::TabAudio(i));
            let ghost = dragging == Some(t.id);
            if t.pinned {
                let bg = if i == active {
                    th.active
                } else if hovered {
                    th.hover
                } else {
                    Color::rgba(255, 255, 255, 9)
                };
                p.rrect(r, 10.0, if ghost { bg.with_alpha(bg.a / 2) } else { bg });
                if i == active {
                    p.rrect(
                        Rect::new(r.x + r.w / 2.0 - 7.0, r.bottom() - 3.0, 14.0, 2.0),
                        1.0,
                        th.accent,
                    );
                }
                let cx = r.x + r.w / 2.0;
                let cy = r.y + r.h / 2.0;
                self.paint_favicon(p, t, cx - 8.0, cy);
                if t.audible || t.muted {
                    p.circle(
                        r.right() - 7.0,
                        r.y + 7.0,
                        6.0,
                        Color::rgb(0x2a, 0x26, 0x36),
                    );
                    speaker(
                        p,
                        r.right() - 11.5,
                        r.y + 7.0,
                        0.75,
                        t.muted,
                        t.audible,
                        now,
                        th.text,
                    );
                }
                if t.loading {
                    p.c.fill_circle((r.x + 6.0) * p.s, (r.y + 6.0) * p.s, 2.5 * p.s, th.accent);
                }
                continue;
            }
            if i == active {
                p.rrect(r, 9.0, th.active);
            } else if hovered {
                p.rrect(r, 9.0, th.hover);
            }
            if ghost {
                p.rrect(r, 9.0, th.accent.with_alpha(30));
            }
            self.paint_favicon(p, t, r.x + 10.0, r.y + r.h / 2.0);
            let show_close = i == active || hovered;
            let sound = t.audible || t.muted;
            let max_w =
                r.w - 44.0 - if show_close { 24.0 } else { 0.0 } - if sound { 22.0 } else { 0.0 };
            let title = p.ellipsize(&t.title, tf, max_w);
            let color = if i == active { th.text } else { th.dim };
            p.text_in(r, r.x + 34.0, &title, tf, color);
            if t.loading {
                p.c.fill_circle((r.x + 25.0) * p.s, (r.y + 9.0) * p.s, 2.5 * p.s, th.accent);
            }
            if sound {
                let ar = if show_close {
                    self.audio_rect(r)
                } else {
                    Rect::new(r.right() - 28.0, r.y + 7.0, 20.0, 20.0)
                };
                if self.hover == Hit::Extra(XHit::TabAudio(i)) {
                    p.rrect(ar, 6.0, th.hover);
                }
                let c = if t.muted { th.dim } else { th.text };
                speaker(
                    p,
                    ar.x + 4.0,
                    ar.y + ar.h / 2.0,
                    1.0,
                    t.muted,
                    t.audible,
                    now,
                    c,
                );
            }
            if show_close {
                let cr = Rect::new(r.right() - 28.0, r.y + 5.0, 24.0, 24.0);
                if self.hover == Hit::TabClose(i) {
                    p.rrect(cr, 6.0, th.hover);
                }
                ui::icon_close(p, cr, 3.8, th.dim);
            }
        }
        // Divisa entre fixadas e comuns.
        if self.tabs.pinned_count() > 0 {
            let y = self.unpinned_top(g) - 3.0;
            p.rect(Rect::new(g.url.x + 8.0, y, g.url.w - 16.0, 1.0), th.outline);
        }
        if self.ui_anim.new_tab > 0.01 {
            p.rrect(
                g.new_tab,
                9.0,
                Color::rgba(255, 255, 255, (self.ui_anim.new_tab * 16.0).round() as u8),
            );
        }
        ui::icon_plus(
            p,
            g.new_tab.x + 18.0,
            g.new_tab.y + g.new_tab.h / 2.0,
            th.dim,
            self.ui_anim.new_tab,
        );
        p.text_in(
            g.new_tab,
            g.new_tab.x + 34.0,
            "Nova aba",
            tf,
            ui::lerp_color(th.dim, th.text, self.ui_anim.new_tab * 0.7),
        );
        // Arrasto: marca de inserção e a aba "na mão".
        if let Some(d) = self.x.drag.as_ref().filter(|d| d.active) {
            if let Some(t) = d.target {
                p.rrect(t.mark, 1.0, th.accent);
            }
            if let Some(tab) = self.tabs.get(d.id) {
                let (mx, my) = self.mouse;
                let r = Rect::new(mx - 60.0, my - 15.0, 170.0, 30.0);
                super::panels::panel_bg(p, r, 9.0);
                self.paint_favicon(p, tab, r.x + 9.0, r.y + 15.0);
                let title = p.ellipsize(&tab.title, FontSpec::new(12.5), r.w - 40.0);
                p.text_in(r, r.x + 32.0, &title, FontSpec::new(12.5), th.text);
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

    /// Relógio das animações da barra (segundos).
    fn anim_clock(&self) -> f32 {
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        START.get_or_init(Instant::now).elapsed().as_secs_f32()
    }

    /// Favoritos, espaços de trabalho e atalhos (parte de baixo da barra).
    pub(super) fn paint_side(&self, p: &mut Painter, g: &Geom) {
        let th = THEME;
        let side = self.side(g);
        let small = FontSpec::new(11.0);
        let f = FontSpec::new(12.5);
        let xh = match self.hover {
            Hit::Extra(h) => Some(h),
            _ => None,
        };
        // Favoritos.
        if let Some(h) = side.bm_header {
            let hov = xh == Some(XHit::BookmarksHeader);
            p.text(
                h.x + 6.0,
                h.y + 15.0,
                "FAVORITOS",
                FontSpec::new(10.5).bold(),
                if hov { th.text } else { th.dim.with_alpha(170) },
            );
            let b = bookmarks::lock();
            if b.bar().is_empty() {
                p.text(
                    h.x + 6.0,
                    h.bottom() + 16.0,
                    "Marque páginas com a estrela",
                    small,
                    th.dim.with_alpha(150),
                );
            }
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
                    let cx = r.right() - 14.0;
                    p.polyline(
                        &[(cx - 3.0, cy - 2.0), (cx, cy + 1.5), (cx + 3.0, cy - 2.0)],
                        1.3,
                        th.dim,
                    );
                }
            }
        }
        // Espaços de trabalho.
        let cur = self.tabs.group();
        for (r, id) in &side.ws {
            let Some(w) = self.x.session.get(*id) else {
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
        if let Some(w) = self.x.session.get(cur) {
            let t = p.ellipsize(&w.name, f, side.ws_label.w);
            p.text_in(
                side.ws_label,
                side.ws_label.x,
                &t,
                f,
                th.text.with_alpha(210),
            );
        }
        let hov = xh == Some(XHit::WorkspaceAdd);
        if hov {
            p.rrect(side.ws_add, 7.0, th.hover);
        }
        ui::icon_plus(
            p,
            side.ws_add.x + 14.0,
            side.ws_add.y + 14.0,
            th.dim,
            if hov { 1.0 } else { 0.0 },
        );
        // Atalhos.
        for (i, r) in side.shortcuts.iter().enumerate() {
            let hov = xh == Some(XHit::Shortcut(i as u8)) || (i == 2 && self.x.dl_panel);
            if hov {
                p.rrect(*r, 8.0, th.hover);
            }
            let c = if hov { th.text } else { th.dim };
            let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
            match i {
                0 => clock_icon(p, cx, cy, c),
                1 => ui::icon_star(p, *r, false, if hov { 1.0 } else { 0.0 }, 0.0),
                _ => self.paint_downloads_button(p, *r, c),
            }
        }
    }

    fn paint_downloads_button(&self, p: &mut Painter, r: Rect, c: Color) {
        let th = THEME;
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let progress = downloads::lock().active_progress();
        // Pulso ao começar ou terminar um download.
        let pulse = self
            .x
            .dl_pulse
            .map(|t| t.elapsed().as_secs_f32() / 0.7)
            .filter(|k| *k < 1.0);
        if let Some(k) = pulse {
            let a = ((1.0 - k) * 120.0) as u8;
            p.circle(cx, cy, 8.0 + k * 10.0, th.accent.with_alpha(a / 3));
        }
        let bob = pulse.map_or(0.0, |k| (k * std::f32::consts::PI * 2.0).sin() * 2.0);
        let ac = if progress.is_some() { th.accent } else { c };
        // Seta para baixo sobre a bandeja.
        p.line((cx, cy - 6.0 + bob), (cx, cy + 2.0 + bob), 1.6, ac);
        p.polyline(
            &[
                (cx - 3.5, cy - 1.5 + bob),
                (cx, cy + 2.5 + bob),
                (cx + 3.5, cy - 1.5 + bob),
            ],
            1.6,
            ac,
        );
        p.polyline(
            &[
                (cx - 6.0, cy + 2.0),
                (cx - 6.0, cy + 6.0),
                (cx + 6.0, cy + 6.0),
                (cx + 6.0, cy + 2.0),
            ],
            1.4,
            c,
        );
        if let Some((frac, n)) = progress {
            let rad = 13.0;
            ring(p, cx, cy, rad, 0.0, 1.0, 2.0, th.outline);
            match frac {
                Some(f) => ring(p, cx, cy, rad, 0.0, f.clamp(0.02, 1.0), 2.0, th.accent),
                None => {
                    // Tamanho desconhecido: arco girando.
                    let t = self.anim_clock() * 0.8;
                    ring(p, cx, cy, rad, t.fract(), 0.25, 2.0, th.accent);
                }
            }
            if n > 1 {
                let b = Rect::new(r.right() - 9.0, r.y - 3.0, 13.0, 13.0);
                p.rrect(b, 6.5, th.accent);
                let s = n.min(9).to_string();
                let w = p.measure(&s, FontSpec::new(9.0).bold());
                p.text(
                    b.x + (13.0 - w) / 2.0,
                    b.y + 10.0,
                    &s,
                    FontSpec::new(9.0).bold(),
                    Color::hex(0x16141d),
                );
            }
        }
    }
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

/// Arco de `start` (fração da volta, 0 = topo) com `len` voltas.
#[allow(clippy::too_many_arguments)]
fn ring(p: &mut Painter, cx: f32, cy: f32, r: f32, start: f32, len: f32, w: f32, c: Color) {
    let steps = ((len * 48.0).ceil() as usize).max(2);
    let pts: Vec<(f32, f32)> = (0..=steps)
        .map(|i| {
            let a = (start + len * i as f32 / steps as f32) * std::f32::consts::TAU
                - std::f32::consts::FRAC_PI_2;
            (cx + r * a.cos(), cy + r * a.sin())
        })
        .collect();
    p.polyline(&pts, w, c);
}

fn clock_icon(p: &mut Painter, cx: f32, cy: f32, c: Color) {
    ring(p, cx, cy, 6.5, 0.0, 1.0, 1.4, c);
    p.line((cx, cy), (cx, cy - 3.8), 1.4, c);
    p.line((cx, cy), (cx + 2.8, cy + 1.6), 1.4, c);
}

/// Alto-falante: com ondas animadas tocando, riscado silenciado.
#[allow(clippy::too_many_arguments)]
fn speaker(p: &mut Painter, x: f32, cy: f32, k: f32, muted: bool, playing: bool, t: f32, c: Color) {
    p.polyline(
        &[
            (x, cy - 2.2 * k),
            (x + 2.6 * k, cy - 2.2 * k),
            (x + 6.0 * k, cy - 5.2 * k),
            (x + 6.0 * k, cy + 5.2 * k),
            (x + 2.6 * k, cy + 2.2 * k),
            (x, cy + 2.2 * k),
            (x, cy - 2.2 * k),
        ],
        1.3,
        c,
    );
    if muted {
        let x0 = x + 8.5 * k;
        p.line((x0, cy - 2.8 * k), (x0 + 5.0 * k, cy + 2.8 * k), 1.3, c);
        p.line((x0, cy + 2.8 * k), (x0 + 5.0 * k, cy - 2.8 * k), 1.3, c);
        return;
    }
    for (n, rad) in [(0.0f32, 3.0f32), (1.0, 6.0)] {
        // Ondas "respiram" enquanto toca.
        let a = if playing {
            0.45 + 0.55 * ((t * 5.0 - n * 1.2).sin() * 0.5 + 0.5)
        } else {
            0.5
        };
        let pts: Vec<(f32, f32)> = (0..=6)
            .map(|i| {
                let ang = (-50.0 + i as f32 * (100.0 / 6.0)).to_radians();
                (x + 6.5 * k + rad * k * ang.cos(), cy + rad * k * ang.sin())
            })
            .collect();
        p.polyline(&pts, 1.2, c.with_alpha((c.a as f32 * a) as u8));
    }
}
