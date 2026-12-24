//! Painéis e avisos da janela da frente "navegador do dia a dia": cartão de
//! permissão, aviso de pop-up bloqueado, editor de favorito (estrela),
//! painel do site (cadeado), painel de downloads, notificações dos sites,
//! menus próprios (aba, espaço de trabalho) e o roteamento de cliques,
//! teclas e avisos (`notify`) para eles.
//!
//! Tudo desenhado pelo `Painter`, no tema atual (claro ou escuro) e com os
//! ícones animados de `icons.rs`.

use std::collections::HashMap;

use super::sidebar::XHit;
use super::*;
use crate::bookmarks;
use crate::downloads;
use crate::icons::IconState;
use crate::internal_api;
use crate::internal_pages;
use crate::notify::Notice;
use crate::permissions::{self, Kind, Setting};
use crate::shortcuts::Action;
use crate::workspaces::Workspaces;
/// Começo da lista de permissões no painel do site (sem o bloqueador).
const SITE_PERMS_Y: f32 = 194.0;
/// Altura da parte do bloqueador no painel do site.
const SITE_SHIELD_H: f32 = 62.0;
/// Fonte dos botões pequenos (linhas de download, permissões do site).
const SMALL_BTN: FontSpec = FontSpec::new(11.5);
/// Tempo de vida das notificações na tela.
const TOAST_SECS: f32 = 6.0;

/// Campo de texto de uma linha (editor de favorito, nome do espaço).
#[derive(Clone, Debug, Default)]
pub(super) struct Field {
    pub text: String,
    pub cursor: usize,
}

pub(super) enum FieldKey {
    Changed,
    Moved,
    Enter,
    Escape,
    Ignored,
}

impl Field {
    pub fn new(t: &str) -> Field {
        Field {
            text: t.to_string(),
            cursor: t.len(),
        }
    }

    pub fn key(&mut self, ev: &KeyEvent, ctrl: bool) -> FieldKey {
        match &ev.logical_key {
            Key::Named(NamedKey::Enter) => FieldKey::Enter,
            Key::Named(NamedKey::Escape) => FieldKey::Escape,
            Key::Named(NamedKey::Backspace) => {
                if let Some((i, _)) = self.text[..self.cursor].char_indices().next_back() {
                    self.text.replace_range(i..self.cursor, "");
                    self.cursor = i;
                }
                FieldKey::Changed
            }
            Key::Named(NamedKey::Delete) => {
                if let Some(ch) = self.text[self.cursor..].chars().next() {
                    let end = self.cursor + ch.len_utf8();
                    self.text.replace_range(self.cursor..end, "");
                }
                FieldKey::Changed
            }
            Key::Named(NamedKey::ArrowLeft) => {
                if let Some((i, _)) = self.text[..self.cursor].char_indices().next_back() {
                    self.cursor = i;
                }
                FieldKey::Moved
            }
            Key::Named(NamedKey::ArrowRight) => {
                if let Some(ch) = self.text[self.cursor..].chars().next() {
                    self.cursor += ch.len_utf8();
                }
                FieldKey::Moved
            }
            Key::Named(NamedKey::Home) => {
                self.cursor = 0;
                FieldKey::Moved
            }
            Key::Named(NamedKey::End) => {
                self.cursor = self.text.len();
                FieldKey::Moved
            }
            Key::Character(c) if ctrl && c.eq_ignore_ascii_case("a") => {
                self.cursor = self.text.len();
                FieldKey::Moved
            }
            Key::Character(c) if ctrl && c.eq_ignore_ascii_case("v") => {
                if let Some(clip) = rush_sys::clipboard_get() {
                    let clean: String = clip.chars().filter(|ch| !ch.is_control()).collect();
                    self.text.insert_str(self.cursor, &clean);
                    self.cursor += clean.len();
                }
                FieldKey::Changed
            }
            _ => {
                let Some(text) = ev.text.as_ref().filter(|_| !ctrl) else {
                    return FieldKey::Ignored;
                };
                let insert: String = text.chars().filter(|c| !c.is_control()).collect();
                if insert.is_empty() {
                    return FieldKey::Ignored;
                }
                self.text.insert_str(self.cursor, &insert);
                self.cursor += insert.len();
                FieldKey::Changed
            }
        }
    }

    /// Desenha o campo (com cursor) em `r`.
    pub fn paint(&self, p: &mut Painter, r: Rect, focus: bool, placeholder: &str) {
        let th = crate::theme::current();
        p.rrect(r, 8.0, if focus { th.field_focus } else { th.field });
        if focus {
            p.stroke_rrect(r, 8.0, 1.2, th.accent.with_alpha(150));
        }
        let f = FontSpec::new(13.0);
        let pad = 10.0;
        let inner = r.w - 2.0 * pad;
        let before = p.measure(&self.text[..self.cursor], f);
        let shift = (before - inner + 2.0).max(0.0);
        p.c.set_clip(Rect::new(
            (r.x + pad - 2.0) * p.s,
            r.y * p.s,
            (inner + 4.0) * p.s,
            r.h * p.s,
        ));
        if self.text.is_empty() {
            p.text_in(r, r.x + pad, placeholder, f, th.dim);
        } else {
            p.text_in(r, r.x + pad - shift, &self.text, f, th.text);
        }
        if focus {
            let cx = r.x + pad + before - shift;
            p.rect(Rect::new(cx, r.y + 7.0, 1.2, r.h - 14.0), th.accent);
        }
        p.c.reset_clip();
    }
}

/// Editor que abre ao marcar a estrela.
pub(super) struct BookmarkEditor {
    pub id: u64,
    pub name: Field,
    pub folder: u64,
    /// Primeira pasta visível na lista (rolagem).
    pub scroll: usize,
    pub fresh: bool,
}

/// Painel do site (clique no cadeado).
pub(super) struct SitePanel {
    pub url: String,
    pub host: String,
    pub origin: String,
    pub cert: Option<rush_net::CertInfo>,
    pub cookies: usize,
    pub perms: Vec<(Kind, Setting)>,
    pub cleared: bool,
    /// O nome do site imita outro.
    pub suspect: Option<crate::omnibox::Suspect>,
    /// O bloqueador, se está ligado nas configurações.
    pub shield: Option<Shield>,
}

pub(super) struct Shield {
    /// Age neste site.
    pub on: bool,
    pub count: u32,
    /// Servidores bloqueados, do mais repetido.
    pub hosts: Vec<(String, u32)>,
}

impl SitePanel {
    /// Onde começa a lista de permissões.
    fn perms_y(&self) -> f32 {
        SITE_PERMS_Y
            + if self.shield.is_some() {
                SITE_SHIELD_H
            } else {
                0.0
            }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum MenuAction {
    Reload(TabId),
    Duplicate(TabId),
    Pin(TabId, bool),
    Mute(TabId),
    MoveTo(TabId, u64),
    MoveToNew(TabId),
    CloseOthers(TabId),
    CloseBelow(TabId),
    Close(TabId),
    NewWorkspace,
    RenameWorkspace(u64),
    ColorWorkspace(u64),
    DeleteWorkspace(u64),
    RemoveBookmark(u64),
    Open(String, bool),
    /// A aba ganha uma janela só dela.
    Detach(TabId),
    ToWindow(TabId, winit::window::WindowId),
    /// Item do menu principal: a mesma ação do atalho.
    Act(Action),
    /// Item do menu do botão direito.
    Ctx(super::ctxmenu::CtxAction),
    Quit,
}

impl MenuAction {
    /// Ícone do item no menu.
    fn icon(&self) -> Option<Icon> {
        Some(match self {
            MenuAction::Ctx(a) => return a.icon(),
            MenuAction::Reload(_) => Icon::Reload,
            MenuAction::Duplicate(_) => Icon::Copy,
            MenuAction::Pin(..) => Icon::Pin,
            MenuAction::Mute(_) => Icon::Speaker,
            MenuAction::MoveTo(..) | MenuAction::MoveToNew(_) => Icon::Workspaces,
            MenuAction::CloseOthers(_) | MenuAction::CloseBelow(_) | MenuAction::Close(_) => {
                Icon::Close
            }
            MenuAction::NewWorkspace => Icon::Plus,
            MenuAction::RenameWorkspace(_) => Icon::Reader,
            MenuAction::ColorWorkspace(_) => Icon::Workspaces,
            MenuAction::DeleteWorkspace(_) | MenuAction::RemoveBookmark(_) => Icon::Close,
            MenuAction::Open(u, _) if u.starts_with("#folder") => Icon::Folder,
            MenuAction::Open(u, _) if u.starts_with("about:") => Icon::Star,
            MenuAction::Detach(_) | MenuAction::ToWindow(..) | MenuAction::Open(_, true) => {
                Icon::NewWindow
            }
            MenuAction::Open(..) => Icon::Globe,
            MenuAction::Quit => Icon::Close,
            MenuAction::Act(a) => match a {
                Action::NewTab => Icon::Plus,
                Action::NewWindow | Action::NewPrivateWindow => Icon::NewWindow,
                Action::SearchTabs => Icon::Search,
                Action::ReopenTab => Icon::Back,
                Action::Bookmarks => Icon::Star,
                Action::History => Icon::History,
                Action::Downloads => Icon::Download,
                Action::Find => Icon::FindInPage,
                Action::Print => Icon::Print,
                Action::ZoomIn => Icon::ZoomIn,
                Action::ZoomOut => Icon::ZoomOut,
                Action::ZoomReset => Icon::Search,
                Action::Fullscreen => Icon::Fullscreen,
                Action::Screenshot => Icon::Screenshot,
                Action::ViewSource => Icon::Reader,
                Action::Devtools => Icon::Extensions,
                Action::ClearData => Icon::Shield,
                Action::Passwords => Icon::Key,
                Action::Back => Icon::Back,
                Action::Forward => Icon::Forward,
                Action::Reload => Icon::Reload,
                _ => Icon::Settings,
            },
        })
    }

    /// O atalho que faz o mesmo, à direita do item.
    pub(super) fn hint(&self, keys: &crate::shortcuts::Keymap) -> Option<String> {
        match self {
            MenuAction::Act(a) => keys.hint(*a),
            MenuAction::Ctx(a) => a.hint().map(str::to_string),
            _ => None,
        }
    }
}

pub(super) struct MenuItem {
    pub label: String,
    pub action: Option<MenuAction>,
}

pub(super) struct Menu {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub items: Vec<MenuItem>,
    pub hover: Option<usize>,
}

pub(super) struct Toast {
    pub title: String,
    pub body: String,
    pub tab: Option<TabId>,
    pub at: Instant,
    pub error: bool,
}

/// Arrasto de uma aba na barra lateral.
pub(super) struct TabDrag {
    pub id: TabId,
    pub from: (f32, f32),
    pub active: bool,
    pub target: Option<super::sidebar::Drop>,
}

/// Estado da frente (um campo só no `App`).
pub(super) struct Extras {
    /// Espaços de trabalho (vão com a sessão).
    pub ws: Workspaces,
    pub bm_editor: Option<BookmarkEditor>,
    pub site: Option<SitePanel>,
    pub dl_panel: bool,
    pub menu: Option<Menu>,
    pub ws_rename: Option<(u64, Field)>,
    pub drag: Option<TabDrag>,
    /// Pop-ups bloqueados por aba.
    pub popups: HashMap<TabId, Vec<String>>,
    /// Endereço do aviso de certificado que a aba mostra.
    pub cert_errors: HashMap<TabId, String>,
    pub toasts: Vec<Toast>,
    /// Busca de abas (`finder.rs`).
    pub finder: Option<super::finder::Finder>,
    /// Senhas e endereços (`fill.rs`).
    pub fill: super::fill::FillUi,
    /// Calendário, horas e cor (`picker.rs`).
    pub picker: super::picker::PickerUi,
    /// "O Rush fechou sem avisar" (`rescue.rs`).
    pub offer_restore: bool,
    pub rescue_hover: Option<super::rescue::Act>,
    /// Item sob o mouse num painel (`id` do botão).
    pub hover: Option<u32>,
}

impl Extras {
    pub fn new() -> Extras {
        Extras {
            ws: Workspaces::default(),
            bm_editor: None,
            site: None,
            dl_panel: false,
            menu: None,
            ws_rename: None,
            drag: None,
            popups: HashMap::new(),
            cert_errors: HashMap::new(),
            toasts: Vec::new(),
            finder: None,
            fill: Default::default(),
            picker: Default::default(),
            offer_restore: false,
            rescue_hover: None,
            hover: None,
        }
    }
}

/// Botões dos painéis (ids para `hover`).
mod btn {
    pub const PERM_ALLOW: u32 = 1;
    pub const PERM_BLOCK: u32 = 2;
    pub const PERM_CLOSE: u32 = 4;
    pub const POP_OPEN: u32 = 10;
    pub const POP_ALWAYS: u32 = 11;
    pub const POP_CLOSE: u32 = 12;
    pub const BM_REMOVE: u32 = 20;
    pub const BM_DONE: u32 = 21;
    pub const BM_NAME: u32 = 22;
    pub const BM_FOLDER: u32 = 100; // + índice
    pub const SITE_CLEAR: u32 = 30;
    pub const SITE_CLOSE: u32 = 31;
    pub const SITE_SHIELD: u32 = 32;
    pub const SITE_PERM: u32 = 200; // + índice
    pub const DL_ALL: u32 = 300;
    pub const WS_OK: u32 = 50;
    pub const TOAST: u32 = 900; // + índice
    pub const DL_ACT: u32 = 1000; // + id * 8 + ação (o resto)
}

/// Um botão de painel: retângulo, id e rótulo.
struct Button {
    r: Rect,
    id: u32,
    label: String,
    primary: bool,
}

/// Uma página da web quer abrir um arquivo do computador? As páginas do
/// navegador (histórico, favoritos) podem.
pub(super) fn web_to_disk(src: &str, url: &str) -> bool {
    src.starts_with("http") && crate::frames::reaches_disk(src, url)
}

impl App {
    // ================================================================ avisos

    /// Liga os avisos do histórico, favoritos, downloads e permissões à
    /// janela, e os downloads à rede.
    pub(super) fn install_notices(proxy: &EventLoopProxy<UserEvent>, loader: Arc<AppLoader>) {
        let p = Mutex::new(proxy.clone());
        crate::notify::install(move |n| {
            if let Ok(p) = p.lock() {
                let _ = p.send_event(UserEvent::Notice(n));
            }
        });
        downloads::init(loader);
    }

    pub(super) fn on_notice(&mut self, n: Notice) {
        match n {
            Notice::Bookmarks
            | Notice::Downloads
            | Notice::DownloadProgress
            | Notice::Permissions => {
                if let Some(ed) = &self.x.bm_editor {
                    if bookmarks::lock().get(ed.id).is_none() {
                        self.x.bm_editor = None;
                    }
                }
                if self.x.site.is_some() {
                    self.refresh_site_panel();
                }
                self.redraw();
            }
            Notice::Adblock => {
                crate::adblock::notice_seen();
                if self.x.site.is_some() {
                    self.refresh_site_panel();
                }
                self.redraw();
            }
            Notice::History => {}
            Notice::DownloadDone(name, err) => {
                let (title, body, error) = match err {
                    None => ("Download concluído".to_string(), name, false),
                    Some(e) => (format!("Falha no download: {name}"), e, true),
                };
                self.push_toast(title, body, None, error);
            }
            Notice::Open(url, new_tab) => {
                if new_tab {
                    self.new_tab(&url, false);
                } else {
                    self.navigate(url);
                }
            }
            Notice::DataCleared => {
                if self.x.site.is_some() {
                    self.refresh_site_panel();
                }
                self.redraw();
            }
        }
    }

    pub(super) fn push_toast(
        &mut self,
        title: String,
        body: String,
        tab: Option<TabId>,
        error: bool,
    ) {
        self.x.toasts.push(Toast {
            title,
            body,
            tab,
            at: Instant::now(),
            error,
        });
        if self.x.toasts.len() > 4 {
            self.x.toasts.remove(0);
        }
        self.redraw();
    }

    // ================================================================ páginas

    /// Uma página pediu para abrir um endereço.
    pub(super) fn on_open(&mut self, id: TabId, url: String, disposition: Disposition) {
        // O clique do meio era num link: não é rolagem.
        self.stop_autoscroll();
        let src = self
            .tabs
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.url().to_string())
            .unwrap_or_default();
        // Botões das páginas de erro.
        if url == internal_pages::BACK {
            let can_back = self.tabs.iter().any(|t| t.id == id && t.history.can_back());
            if can_back {
                self.traverse(id, -1);
            } else {
                self.navigate_tab(id, HOME.into(), true);
            }
            return;
        }
        if let Some(q) = url
            .strip_prefix(internal_pages::PROCEED)
            .and_then(|r| r.strip_prefix('?'))
        {
            let target = internal_pages::decode_param(q);
            // Só a aba que mostra o aviso daquele endereço pode seguir.
            if self.x.cert_errors.get(&id) == Some(&target) {
                self.loader.net.allow_invalid_cert(&bare_host(&target));
                self.navigate_tab(id, target, false);
            }
            return;
        }
        let internal_src = internal_api::is_internal(&src);
        let allowed =
            navigable(&url) || (internal_src && (internal_api::is_internal(&url) || url == HOME));
        if !allowed || web_to_disk(&src, &url) {
            return;
        }
        // Abas novas sem gesto recente da pessoa são pop-ups: o renderer já
        // marca `window.open` sem ativação (`Popup`) e o navegador confere a
        // ativação que ele mesmo viu (`popup_allowed`). Bloqueados vão para o
        // aviso "Pop-up bloqueado", que deixa abrir ou liberar o site.
        let here = matches!(disposition, Disposition::Current | Disposition::Replace);
        if !here && disposition != Disposition::Background && self.popup_is_ad(id, &src, &url) {
            return;
        }
        if !here && !self.popup_passes(id, &src, &url, disposition != Disposition::Popup) {
            return;
        }
        match disposition {
            Disposition::Background => self.new_background_tab(url),
            Disposition::Foreground => self.new_tab(&url, false),
            Disposition::NewWindow => self.shared.ask(windows::Request::NewWindow(vec![url])),
            Disposition::NewTab | Disposition::Popup => self.open_child_tab(id, &url),
            Disposition::Replace => self.navigate_replacing(id, url, None),
            Disposition::Current => {
                if self.tabs.get_mut(id).is_some() {
                    self.navigate_tab(id, url, true);
                }
            }
        }
    }

    /// Navega no lugar da entrada atual do histórico.
    pub(super) fn navigate_replacing(&mut self, id: TabId, url: String, post: Option<Form>) {
        let leave = super::dialogs::Leave::Go {
            url: url.clone(),
            push: false,
            replace: true,
            post: post.clone(),
        };
        if self.hold_leave(id, leave) {
            return;
        }
        let url = self.clean_url(id, url);
        if let Some(t) = self.tabs.get_mut(id) {
            t.history.replace_page(&url);
            self.navigate_with(id, url, false, post);
        }
    }

    /// Pop-up que as listas do bloqueador barram: há regras só para eles,
    /// que costumam pegar carona num clique de verdade.
    fn popup_is_ad(&mut self, id: TabId, src: &str, url: &str) -> bool {
        let ad = self.host_of_tab(id).map(|h| h.id).is_some_and(|h| {
            crate::adblock::check(h, Some(src), url, rush_filter::Kind::Popup).is_err()
        });
        if ad {
            self.redraw();
        }
        ad
    }

    /// Aba nova aberta pela página (`target=_blank`, `window.open`).
    /// Uma aba ou janela nova pedida pela página pode abrir? Senão, entra no
    /// aviso "Pop-up bloqueado".
    fn popup_passes(&mut self, id: TabId, src: &str, url: &str, gesture: bool) -> bool {
        let origin = permissions::origin_of(src);
        let site_allows = permissions::lock().setting(&origin, Kind::Popups) == Setting::Allow;
        let gesture = gesture && self.popup_allowed(id);
        if !self.cfg.s.content.block_popups || site_allows || gesture {
            return true;
        }
        let list = self.x.popups.entry(id).or_default();
        if !list.iter().any(|u| u == url) {
            list.push(url.to_string());
        }
        if list.len() > 10 {
            list.remove(0);
        }
        self.redraw();
        false
    }

    /// `window.open` da página: aba nova ou, se ela pediu tamanho, janela.
    pub(super) fn on_open_window(
        &mut self,
        id: TabId,
        child: u32,
        url: String,
        features: String,
        gesture: bool,
    ) {
        let Some(src) = self.tabs.get(id).map(|t| t.url().to_string()) else {
            return;
        };
        if !navigable(&url)
            || web_to_disk(&src, &url)
            || self.popup_is_ad(id, &src, &url)
            || !self.popup_passes(id, &src, &url, gesture)
        {
            // A página não fica esperando uma janela que não existe.
            if let Some(h) = self.host_of_tab(id) {
                h.send(&ToRenderer::WindowClosed(child));
            }
            return;
        }
        if super::windows::PopupFeatures::wants_window(&features) {
            self.shared.ask(super::windows::Request::Popup {
                opener: id,
                child,
                url,
                features,
            });
        } else if super::windows::no_opener(&features) {
            self.new_tab(&url, false);
        } else {
            self.open_child_tab(id, &url);
            let last = self.tabs.active_mut();
            if let Some(c) = last.content.as_mut() {
                c.child_no = child;
            }
        }
    }

    fn open_child_tab(&mut self, opener: TabId, url: &str) {
        self.new_tab(url, true);
        let child_id = self.tabs.active().id;
        if let Some(c) = self.tabs.get_mut(child_id).and_then(|t| t.content.as_mut()) {
            c.opener = Some(opener);
            if let Some(h) = &c.host {
                h.send(&ToRenderer::SetOpener(true));
            }
        }
    }

    /// A navegação terminou (documento ou erro): guarda o aviso de
    /// certificado para o "continuar mesmo assim".
    pub(super) fn note_fetch_result(
        &mut self,
        id: TabId,
        url: &str,
        r: &Result<rush_engine::Resource, String>,
    ) {
        match r {
            Err(e) if internal_pages::classify(e) == internal_pages::NetError::Cert => {
                self.x.cert_errors.insert(id, url.to_string());
            }
            _ => {
                self.x.cert_errors.remove(&id);
            }
        }
        self.sync_tab_audio(id);
    }

    /// O documento da aba mudou.
    pub(super) fn on_committed_extra(&mut self, id: TabId, url: &str) {
        let origin = permissions::origin_of(url);
        if let Some(hid) = self.host_of_tab(id).map(|h| h.id) {
            permissions::lock().dismiss_host(hid, Some(&origin));
        }
        if self.x.popups.contains_key(&id) {
            self.x.popups.remove(&id);
        }
        self.fill_committed(id);
        if self.is_active(id) {
            self.close_picker();
        }
        self.sync_tab_audio(id);
        self.warn_lookalike(id, url);
        if self.x.site.as_ref().is_some_and(|s| s.url != url) && self.is_active(id) {
            self.x.site = None;
        }
        self.cfg.mark_session();
    }

    /// Silenciar e reprodução automática valem para o processo atual.
    pub(super) fn sync_tab_audio(&mut self, id: TabId) {
        let Some(t) = self.tabs.get(id) else { return };
        let origin = permissions::origin_of(t.url());
        let block = permissions::lock().setting(&origin, Kind::Autoplay) == Setting::Block;
        for h in t
            .content
            .iter()
            .flat_map(|c| c.host.iter().chain(c.frames.hosts()))
        {
            h.audio().set_muted(t.muted);
            h.audio().set_autoplay_blocked(block);
        }
        let (audible, muted) = (t.audible, t.muted);
        self.ui_anim.set_tab_audio(id, audible, muted);
    }

    /// Som de todas as abas (depois de restaurar a sessão).
    pub(super) fn sync_all_tab_audio(&mut self) {
        let ids: Vec<TabId> = self.tabs.iter().map(|t| t.id).collect();
        for id in ids {
            self.sync_tab_audio(id);
        }
    }

    pub(super) fn on_tab_audio(&mut self, id: TabId, on: bool) {
        if let Some(t) = self.tabs.get_mut(id) {
            if t.audible != on {
                t.audible = on;
                let muted = t.muted;
                self.ui_anim.set_tab_audio(id, on, muted);
                self.redraw();
            }
        }
    }

    pub(super) fn toggle_mute(&mut self, id: TabId) {
        let Some(t) = self.tabs.get_mut(id) else {
            return;
        };
        t.muted = !t.muted;
        self.cfg.mark_session();
        self.sync_tab_audio(id);
        self.redraw();
    }

    /// Tela cheia pedida pela página: vale se o site não estiver bloqueado.
    pub(super) fn fullscreen_allowed(&self, id: TabId) -> bool {
        let Some(t) = self.tabs.get(id) else {
            return false;
        };
        let origin = permissions::origin_of(t.url());
        permissions::lock().setting(&origin, Kind::Fullscreen) != Setting::Block
    }

    /// Ao entrar na aba, a página percebe o gesto (reprodução automática).
    pub(super) fn note_page_gesture(&self) {
        if self.tabs.is_empty() {
            return;
        }
        if let Some(h) = self
            .tabs
            .active()
            .content
            .as_ref()
            .and_then(|c| c.host.as_ref())
        {
            h.audio().note_input();
        }
    }

    // ================================================================ favoritos

    pub(super) fn is_bookmarked(&self, url: &str) -> bool {
        !url.is_empty() && !url.starts_with("about:") && bookmarks::lock().is_bookmarked(url)
    }

    /// Estrela (ou `Ctrl+D`): marca na barra de favoritos e abre o editor;
    /// já marcado, só abre o editor.
    pub(super) fn toggle_bookmark(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let url = self.tabs.active().url().to_string();
        let title = self.tabs.active().title.clone();
        if url.is_empty() || url.starts_with("about:") {
            return;
        }
        if crate::profile::is_private() {
            self.push_toast(
                "Janela privada".into(),
                "Favoritos só são gravados nas janelas normais.".into(),
                None,
                false,
            );
            self.redraw();
            return;
        }
        if self.x.bm_editor.is_some() {
            self.close_bookmark_editor();
            return;
        }
        let mut b = bookmarks::lock();
        let (id, fresh) = match b.find_url(&url) {
            Some(id) => (Some(id), false),
            None => (b.add(bookmarks::BAR, &title, &url, None), true),
        };
        let Some(id) = id else { return };
        let node_title = b.get(id).map(|n| n.title.clone()).unwrap_or_default();
        let folder = b.parent_of(id).unwrap_or(bookmarks::BAR);
        drop(b);
        if fresh {
            self.ui_anim.trigger_star_pop();
            crate::notify::send(Notice::Bookmarks);
        }
        self.close_panels();
        self.x.bm_editor = Some(BookmarkEditor {
            id,
            name: Field::new(&node_title),
            folder,
            scroll: 0,
            fresh,
        });
        self.redraw();
    }

    fn close_bookmark_editor(&mut self) {
        if let Some(ed) = self.x.bm_editor.take() {
            let mut b = bookmarks::lock();
            if b.get(ed.id).is_some() {
                let name = ed.name.text.trim();
                if !name.is_empty() {
                    b.update(ed.id, Some(name), None);
                }
                if b.parent_of(ed.id) != Some(ed.folder) {
                    b.move_to(ed.id, ed.folder, None);
                }
            }
        }
        self.redraw();
    }

    fn bookmark_editor_rect(&self, g: &Geom) -> Option<Rect> {
        self.x.bm_editor.as_ref()?;
        Some(Rect::new(g.url.x, g.url.bottom() + 6.0, 300.0, 300.0))
    }

    // ================================================================ painel do site

    /// O cadeado: painel com segurança, certificado, cookies e permissões.
    pub(super) fn toggle_site_panel(&mut self) {
        if self.x.site.take().is_some() {
            self.redraw();
            return;
        }
        if self.tabs.is_empty() {
            return;
        }
        let url = self.tabs.active().url().to_string();
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            return;
        }
        self.close_panels();
        let host = display_host(&url).to_string();
        self.x.site = Some(SitePanel {
            suspect: self.host_name(&url).suspect,
            origin: permissions::origin_of(&url),
            host,
            url,
            cert: None,
            cookies: 0,
            perms: Vec::new(),
            cleared: false,
            shield: None,
        });
        self.refresh_site_panel();
        self.redraw();
    }

    fn refresh_site_panel(&mut self) {
        let host = (!self.tabs.is_empty())
            .then(|| self.host_of_tab(self.tabs.active().id).map(|h| h.id))
            .flatten();
        let Some(s) = self.x.site.as_mut() else {
            return;
        };
        s.shield = crate::adblock::enabled().then(|| Shield {
            on: crate::adblock::active_on(&s.url),
            count: host.map_or(0, crate::adblock::blocked),
            hosts: host.map(crate::adblock::blocked_hosts).unwrap_or_default(),
        });
        let bare = bare_host(&s.url);
        s.cert = self.loader.net.cert_info(&bare);
        s.cookies = self.loader.net.cookies_for_site(&bare).len();
        s.perms = permissions::lock().for_origin(&s.origin);
    }

    fn site_panel_rect(&self, g: &Geom) -> Option<Rect> {
        let s = self.x.site.as_ref()?;
        let rows = s.perms.len().max(1) as f32;
        Some(Rect::new(
            g.url.x,
            g.url.bottom() + 6.0,
            330.0,
            s.perms_y() + 58.0 + rows * 30.0,
        ))
    }

    // ================================================================ downloads

    pub(super) fn start_download_from_page(
        &mut self,
        id: TabId,
        url: String,
        filename: Option<String>,
    ) {
        let referrer = self
            .tabs
            .get(id)
            .map(|t| t.url().to_string())
            .filter(|u| u.starts_with("http"));
        // Numa thread: o "salvar como" (se ligado) é modal.
        let _ = std::thread::Builder::new()
            .name("rush-download-start".into())
            .spawn(move || downloads::start(&url, filename.as_deref(), referrer));
        self.redraw();
    }

    /// O leitor de PDF salva o arquivo aberto. O renderer não é confiável:
    /// só entra o que parece um PDF, e sempre com esse nome.
    pub(super) fn save_open_pdf(&mut self, id: TabId, filename: &str, data: Vec<u8>) {
        let Some(url) = self.tabs.get(id).map(|t| t.url().to_string()) else {
            return;
        };
        let head = &data[..data.len().min(4096)];
        if !head.windows(5).any(|w| w == b"%PDF-") {
            return;
        }
        let mut name = downloads::sanitize_filename(filename);
        if !name.to_ascii_lowercase().ends_with(".pdf") {
            name.push_str(".pdf");
        }
        let _ = std::thread::Builder::new()
            .name("rush-download-start".into())
            .spawn(move || {
                // Uma falha ao gravar aparece na lista de downloads.
                let _ = downloads::save_bytes(&url, &name, "application/pdf", None, &data);
            });
        self.redraw();
    }

    fn downloads_panel_rect(&self, g: &Geom) -> Option<Rect> {
        if !self.x.dl_panel {
            return None;
        }
        let n = downloads::lock().items().take(5).count().max(1) as f32;
        let h = 52.0 + n * 58.0;
        let b = g.downloads.unwrap_or(g.settings);
        Some(self.fit_panel(Rect::new(g.url.x, (b.y - h - 8.0).max(8.0), 330.0, h)))
    }

    /// Botão de downloads do rodapé: abre e fecha o painel.
    pub(super) fn toggle_downloads_panel(&mut self) {
        let open = !self.x.dl_panel;
        self.close_panels();
        self.x.dl_panel = open;
        self.redraw();
    }

    /// Painel dentro da janela (com a barra à direita, ele abre para a
    /// esquerda).
    pub(super) fn fit_panel(&self, r: Rect) -> Rect {
        let (w, _) = self.logical_size();
        Rect::new(r.x.min(w - r.w - 8.0).max(8.0), r.y, r.w, r.h)
    }

    // ================================================================ geral

    pub(super) fn close_panels(&mut self) {
        if self.x.bm_editor.is_some() {
            self.close_bookmark_editor();
        }
        self.x.site = None;
        self.x.dl_panel = false;
        self.x.menu = None;
        self.x.ws_rename = None;
        self.x.finder = None;
        self.close_fill_menu();
    }

    /// O pedido de permissão que a aba mostra agora (do documento dela).
    pub(super) fn prompt_id(&self, id: TabId) -> Option<u64> {
        let hid = self.host_of_tab(id)?.id;
        permissions::lock().prompt_for(hid).map(|p| p.id)
    }

    /// Algo da frente está por cima do cartão da página (a janela recompõe
    /// tudo a cada quadro enquanto estiver).
    pub(super) fn overlay_over_card(&self) -> bool {
        let tab_prompt = !self.tabs.is_empty() && {
            let id = self.tabs.active().id;
            self.prompt_id(id).is_some() || self.x.popups.contains_key(&id)
        };
        tab_prompt
            || !self.x.toasts.is_empty()
            || self.x.bm_editor.is_some()
            || self.x.site.is_some()
            || self.x.dl_panel
            || self.x.menu.is_some()
            || self.x.ws_rename.is_some()
            || self.x.finder.is_some()
            || self.rescue_shown()
            || self.sheet_shown()
            || self.fill_shown()
            || self.picker_shown()
            || self.autoscrolling()
            || self.drop_at.is_some()
            || self.x.drag.as_ref().is_some_and(|d| d.active)
            || self.shot.is_some()
            || self.top.open
            || self.ui_anim.top_amount() > 0.0
    }

    /// Próximo momento em que algo da frente muda sozinho (notificação some,
    /// pulso do botão de downloads).
    pub(super) fn extras_deadline(&mut self) -> Option<Instant> {
        let now = Instant::now();
        let before = self.x.toasts.len();
        self.x
            .toasts
            .retain(|t| t.at.elapsed().as_secs_f32() < TOAST_SECS);
        if self.x.toasts.len() != before {
            self.full = true;
            if let Some(w) = &self.win {
                w.window.request_redraw();
            }
        }
        let mut next: Option<Instant> = self
            .x
            .toasts
            .iter()
            .map(|t| t.at + Duration::from_secs_f32(TOAST_SECS))
            .min();
        // Entrada e saída animadas das notificações: 60 Hz.
        let animating = self.x.toasts.iter().any(|t| {
            let e = t.at.elapsed().as_secs_f32();
            e < 0.25 || e > TOAST_SECS - 0.3
        });
        if animating {
            self.full = true;
            if let Some(w) = &self.win {
                w.window.request_redraw();
            }
            next = Some(now + Duration::from_millis(16));
        }
        next
    }

    // ================================================================ cliques

    /// Retângulos e botões dos painéis abertos, de cima para baixo.
    fn panel_buttons(&self, p: Option<&mut Painter>) -> (Vec<Rect>, Vec<Button>) {
        let g = self.geom();
        let side = self.side(&g);
        let mut areas = Vec::new();
        let mut buttons = Vec::new();
        let mut p = p;
        let th = self.cfg.theme;
        let f = g.m.font(12.5);
        let bold = g.m.font(13.5).bold();
        let small = g.m.font(11.5);
        let now = Instant::now();
        // Botão de ícone (fechar) com o realce do hover.
        let hover_st = |id: u32| IconState {
            hover: if self.x.hover == Some(id) { 1.0 } else { 0.0 },
            ..IconState::IDLE
        };
        let card = g.card;
        let active = (!self.tabs.is_empty()).then(|| self.tabs.active());

        let measure = |t: &str, f: FontSpec| self.fonts.advance(t, &f);
        let button = |r: Rect, id: u32, label: &str, primary: bool| Button {
            r,
            id,
            label: label.to_string(),
            primary,
        };

        // ---------------------------------------------- cartão de permissão
        let mut top = card.y + 12.0;
        if let Some(t) = active {
            let hid = self.host_of_tab(t.id).map(|h| h.id);
            let perms = permissions::lock();
            if let Some(pr) = hid.and_then(|h| perms.prompt_for(h)) {
                let w = 390.0f32.min(card.w - 24.0).max(240.0);
                let r = Rect::new(card.x + 12.0, top, w, 108.0);
                areas.push(r);
                let allow = Rect::new(r.right() - 104.0, r.bottom() - 42.0, 92.0, 30.0);
                let block = Rect::new(allow.x - 100.0, allow.y, 92.0, 30.0);
                let close = Rect::new(r.right() - 32.0, r.y + 8.0, 24.0, 24.0);
                buttons.push(button(allow, btn::PERM_ALLOW, "Permitir", true));
                buttons.push(button(block, btn::PERM_BLOCK, "Bloquear", false));
                buttons.push(button(close, btn::PERM_CLOSE, "", false));
                if let Some(p) = p.as_deref_mut() {
                    panel_bg(p, r, 14.0);
                    let host = display_host(&pr.origin).to_string();
                    perm_icon(
                        p,
                        Rect::new(r.x + 14.0, r.y + 16.0, 30.0, 30.0),
                        pr.kind,
                        now,
                    );
                    let line1 = p.ellipsize(&host, bold, w - 100.0);
                    p.text(r.x + 54.0, r.y + 28.0, &line1, bold, th.text);
                    let line2 = format!("quer {}", pr.kind.ask());
                    let line2 = p.ellipsize(&line2, f, w - 70.0);
                    p.text(r.x + 54.0, r.y + 47.0, &line2, f, th.dim);
                    icons::draw_button(
                        p,
                        Icon::Close,
                        close,
                        14.0,
                        th.dim,
                        &hover_st(btn::PERM_CLOSE),
                        now,
                    );
                    // A escolha vale para o site até mudar no cadeado.
                    let note = p.ellipsize("Fica salvo para o site", small, block.x - r.x - 20.0);
                    p.text(r.x + 16.0, allow.y + 19.0, &note, small, th.dim);
                }
                top = r.bottom() + 8.0;
            }
        }

        // ---------------------------------------------- pop-up bloqueado
        if let Some(list) = active.and_then(|t| self.x.popups.get(&t.id)) {
            let w = 420.0f32.min(card.w - 24.0).max(260.0);
            let r = Rect::new(card.right() - w - 12.0, card.y + 12.0, w, 78.0);
            let r = if areas.iter().any(|a| a.intersect(&r).w > 0.0) {
                Rect::new(r.x, top, r.w, r.h)
            } else {
                r
            };
            areas.push(r);
            let close = Rect::new(r.right() - 32.0, r.y + 8.0, 24.0, 24.0);
            let always_w = measure("Sempre permitir neste site", f) + 24.0;
            let always = Rect::new(
                r.right() - always_w - 12.0,
                r.bottom() - 38.0,
                always_w,
                28.0,
            );
            let open = Rect::new(always.x - 86.0, always.y, 78.0, 28.0);
            buttons.push(button(close, btn::POP_CLOSE, "", false));
            buttons.push(button(
                always,
                btn::POP_ALWAYS,
                "Sempre permitir neste site",
                false,
            ));
            buttons.push(button(open, btn::POP_OPEN, "Abrir", true));
            if let Some(p) = p.as_deref_mut() {
                panel_bg(p, r, 12.0);
                icons::draw(
                    p,
                    Icon::Shield,
                    Rect::new(r.x + 12.0, r.y + 11.0, 20.0, 20.0),
                    th.warning(),
                    &IconState::with_active(true),
                    now,
                );
                let title = if list.len() == 1 {
                    "Pop-up bloqueado".to_string()
                } else {
                    format!("{} pop-ups bloqueados", list.len())
                };
                p.text(r.x + 44.0, r.y + 26.0, &title, bold, th.text);
                let u = list.last().map(String::as_str).unwrap_or("");
                let u = p.ellipsize(u, small, open.x - r.x - 24.0);
                p.text(r.x + 14.0, r.bottom() - 19.0, &u, small, th.dim);
                icons::draw_button(
                    p,
                    Icon::Close,
                    close,
                    14.0,
                    th.dim,
                    &hover_st(btn::POP_CLOSE),
                    now,
                );
            }
        }

        // ---------------------------------------------- editor de favorito
        if let (Some(ed), Some(r)) = (&self.x.bm_editor, self.bookmark_editor_rect(&g)) {
            areas.push(r);
            let name = Rect::new(r.x + 14.0, r.y + 58.0, r.w - 28.0, 32.0);
            buttons.push(button(name, btn::BM_NAME, "", false));
            let folders = bookmarks::lock().folders();
            let list_top = r.y + 122.0;
            let visible = 4usize;
            for (k, (fid, title, depth)) in folders.iter().enumerate().skip(ed.scroll).take(visible)
            {
                let row = Rect::new(
                    r.x + 10.0,
                    list_top + (k - ed.scroll) as f32 * 30.0,
                    r.w - 20.0,
                    28.0,
                );
                let mut b = button(row, btn::BM_FOLDER + k as u32, title, *fid == ed.folder);
                b.label = format!("{}{}", "   ".repeat(*depth), title);
                buttons.push(b);
            }
            let done = Rect::new(r.right() - 104.0, r.bottom() - 42.0, 92.0, 30.0);
            let remove = Rect::new(done.x - 100.0, done.y, 92.0, 30.0);
            buttons.push(button(done, btn::BM_DONE, "Concluído", true));
            buttons.push(button(remove, btn::BM_REMOVE, "Remover", false));
            if let Some(p) = p.as_deref_mut() {
                panel_bg(p, r, 14.0);
                let title = if ed.fresh {
                    "Favorito adicionado"
                } else {
                    "Editar favorito"
                };
                icons::draw(
                    p,
                    Icon::Star,
                    Rect::new(r.x + 14.0, r.y + 13.0, 20.0, 20.0),
                    th.warning(),
                    &IconState::with_active(true),
                    now,
                );
                p.text(r.x + 42.0, r.y + 28.0, title, bold, th.text);
                p.text(r.x + 14.0, r.y + 52.0, "Nome", small, th.dim);
                ed.name.paint(p, name, true, "Nome do favorito");
                p.text(r.x + 14.0, r.y + 114.0, "Pasta", small, th.dim);
                if folders.len() > visible {
                    let more = format!(
                        "{}/{}",
                        (ed.scroll + visible).min(folders.len()),
                        folders.len()
                    );
                    let mw = p.measure(&more, small);
                    p.text(r.right() - 14.0 - mw, r.y + 114.0, &more, small, th.dim);
                }
            }
        }

        // ---------------------------------------------- painel do site
        if let (Some(s), Some(r)) = (&self.x.site, self.site_panel_rect(&g)) {
            areas.push(r);
            let close = Rect::new(r.right() - 32.0, r.y + 8.0, 24.0, 24.0);
            buttons.push(button(close, btn::SITE_CLOSE, "", false));
            if let Some(sh) = &s.shield {
                let label = if sh.on { "Desligar aqui" } else { "Ligar aqui" };
                let bw = measure(label, small) + 22.0;
                let b = Rect::new(r.right() - bw - 14.0, r.y + SITE_PERMS_Y - 14.0, bw, 24.0);
                buttons.push(button(b, btn::SITE_SHIELD, label, false));
            }
            let mut y = r.y + s.perms_y();
            for (k, (kind, setting)) in s.perms.iter().enumerate() {
                let label = match setting {
                    Setting::Allow => "Permitido",
                    Setting::Block => "Bloqueado",
                    Setting::Ask => "Perguntar",
                };
                let bw = measure(label, small) + 22.0;
                let b = Rect::new(r.right() - bw - 14.0, y + 1.0, bw, 24.0);
                buttons.push(button(b, btn::SITE_PERM + k as u32, label, false));
                let _ = kind;
                y += 30.0;
            }
            if s.perms.is_empty() {
                y += 30.0;
            }
            let clear = Rect::new(r.x + 14.0, y + 14.0, r.w - 28.0, 32.0);
            buttons.push(button(
                clear,
                btn::SITE_CLEAR,
                if s.cleared {
                    "Dados deste site apagados"
                } else {
                    "Limpar dados deste site"
                },
                false,
            ));
            if let Some(p) = p.as_deref_mut() {
                paint_site_panel(p, r, s);
                icons::draw_button(
                    p,
                    Icon::Close,
                    close,
                    14.0,
                    th.dim,
                    &hover_st(btn::SITE_CLOSE),
                    now,
                );
            }
        }

        // ---------------------------------------------- painel de downloads
        if let Some(r) = self.downloads_panel_rect(&g) {
            areas.push(r);
            let m = downloads::lock();
            let items: Vec<&downloads::Item> = m.items().take(5).collect();
            let all = Rect::new(r.x + 10.0, r.bottom() - 40.0, r.w - 20.0, 30.0);
            buttons.push(button(all, btn::DL_ALL, "Ver todos os downloads", false));
            let mut text_w = Vec::new();
            for (k, it) in items.iter().enumerate() {
                let row_y = r.y + 10.0 + k as f32 * 58.0;
                let acts = dl_actions(it);
                let mut bx = r.right() - 14.0;
                for (a, label) in acts.iter().rev() {
                    let bw = measure(label, SMALL_BTN.bold()) + 16.0;
                    bx -= bw;
                    let b = Rect::new(bx, row_y + 12.0, bw, 24.0);
                    buttons.push(button(
                        b,
                        btn::DL_ACT + it.id as u32 * 8 + *a as u32,
                        label,
                        *a == 0,
                    ));
                    bx -= 6.0;
                }
                text_w.push(bx - (r.x + 12.0 + 40.0) - 4.0);
            }
            if let Some(p) = p.as_deref_mut() {
                panel_bg(p, r, 14.0);
                if items.is_empty() {
                    p.text(r.x + 16.0, r.y + 32.0, "Nenhum download ainda", f, th.dim);
                }
                for (k, it) in items.iter().enumerate() {
                    let row_y = r.y + 10.0 + k as f32 * 58.0;
                    paint_download_row(
                        p,
                        Rect::new(r.x + 12.0, row_y, r.w - 24.0, 54.0),
                        it,
                        text_w[k],
                    );
                }
            }
            drop(m);
        }

        // ---------------------------------------------- notificações
        let mut ty = card.bottom() - 12.0;
        for (k, t) in self.x.toasts.iter().enumerate().rev() {
            let e = now.duration_since(t.at).as_secs_f32();
            let appear = (e / 0.22).clamp(0.0, 1.0);
            let leave = ((TOAST_SECS - e) / 0.3).clamp(0.0, 1.0);
            let k_anim = ease_out(appear.min(leave));
            let lines = t.body.lines().count().clamp(1, 3) as f32;
            let h = 40.0 + lines * 16.0;
            let w = 320.0f32.min(card.w - 24.0);
            let slide = (1.0 - k_anim) * 40.0;
            let r = Rect::new(card.right() - w - 12.0 + slide, ty - h, w, h);
            ty -= h + 8.0;
            areas.push(r);
            buttons.push(button(r, btn::TOAST + k as u32, "", false));
            if let Some(p) = p.as_deref_mut() {
                let a = (k_anim * 255.0) as u8;
                p.rrect(
                    Rect::new(r.x - 1.0, r.y - 1.0, r.w + 2.0, r.h + 2.0),
                    13.0,
                    th.outline.with_alpha((a as u32 * 20 / 255) as u8),
                );
                p.rrect(r, 12.0, th.popup.with_alpha(a.max(1)));
                let (icon, col) = if t.error {
                    (Icon::Warning, th.danger())
                } else {
                    (Icon::Bell, th.accent)
                };
                icons::draw(
                    p,
                    icon,
                    Rect::new(r.x + 9.0, r.y + 13.0, 14.0, 14.0),
                    col.fade(k_anim),
                    &IconState::IDLE,
                    now,
                );
                let title = p.ellipsize(&t.title, bold, r.w - 40.0);
                p.text(r.x + 28.0, r.y + 25.0, &title, bold, th.text.with_alpha(a));
                for (i, line) in t.body.lines().take(3).enumerate() {
                    let l = p.ellipsize(line, small, r.w - 40.0);
                    p.text(
                        r.x + 28.0,
                        r.y + 44.0 + i as f32 * 16.0,
                        &l,
                        small,
                        th.dim.with_alpha(a),
                    );
                }
            }
        }

        // ---------------------------------------------- nome do espaço
        if let Some((_, field)) = &self.x.ws_rename {
            let b = side.ws_add;
            let r = Rect::new(
                (b.right() - 260.0).max(8.0),
                (b.y - 98.0).max(8.0),
                260.0,
                90.0,
            );
            areas.push(r);
            let ok = Rect::new(r.right() - 92.0, r.bottom() - 38.0, 80.0, 28.0);
            buttons.push(button(ok, btn::WS_OK, "Salvar", true));
            if let Some(p) = p.as_deref_mut() {
                panel_bg(p, r, 12.0);
                p.text(r.x + 12.0, r.y + 22.0, "Nome do espaço", small, th.dim);
                field.paint(
                    p,
                    Rect::new(r.x + 12.0, r.y + 28.0, r.w - 24.0, 28.0),
                    true,
                    "Espaço",
                );
            }
        }

        // ---------------------------------------------- menu
        if let Some(m) = &self.x.menu {
            let r = menu_rect(m, &g);
            areas.push(r);
            if let Some(p) = p.as_deref_mut() {
                panel_bg(p, r, 10.0);
                for (i, it) in m.items.iter().enumerate() {
                    let row = Rect::new(r.x + 5.0, r.y + 6.0 + i as f32 * 30.0, r.w - 10.0, 28.0);
                    if it.action.is_none() && it.label.is_empty() {
                        p.rect(
                            Rect::new(row.x + 6.0, row.y + 14.0, row.w - 12.0, 1.0),
                            th.outline,
                        );
                        continue;
                    }
                    if m.hover == Some(i) && it.action.is_some() {
                        p.rrect(row, 6.0, th.active);
                    }
                    let col = if it.action.is_some() {
                        th.text
                    } else {
                        th.dim.fade(0.6)
                    };
                    if let Some(icon) = it.action.as_ref().and_then(MenuAction::icon) {
                        self.paint_menu_icon(p, row, i, icon, th.dim, now);
                    }
                    let mut room = row.w - 44.0;
                    let hint = it.action.as_ref().and_then(|a| a.hint(&self.cfg.keymap));
                    if let Some(h) = hint {
                        let hw = p.measure(&h, small);
                        p.text_in(row, row.right() - 10.0 - hw, &h, small, th.dim);
                        room -= hw + 12.0;
                    }
                    let label = p.ellipsize(&it.label, f, room);
                    p.text_in(row, row.x + 34.0, &label, f, col);
                }
            }
        }

        // Botões por cima de tudo (o estado de hover vem do `App`).
        if let Some(p) = p {
            for b in &buttons {
                if b.label.is_empty() {
                    continue;
                }
                let hover = self.x.hover == Some(b.id);
                if (btn::BM_FOLDER..btn::SITE_PERM).contains(&b.id) {
                    // Linhas da lista de pastas.
                    if b.primary {
                        p.rrect(b.r, 7.0, th.accent.with_alpha(60));
                    } else if hover {
                        p.rrect(b.r, 7.0, th.hover);
                    }
                    let depth = (b.label.len() - b.label.trim_start().len()) / 3;
                    let indent = depth as f32 * 14.0;
                    folder_icon(p, b.r.x + 8.0 + indent, b.r.y + b.r.h / 2.0, th.dim);
                    let t = p.ellipsize(b.label.trim_start(), f, b.r.w - 40.0 - indent);
                    p.text_in(b.r, b.r.x + 28.0 + indent, &t, f, th.text);
                    continue;
                }
                let (bg, fg) = if b.primary {
                    (
                        if hover {
                            ui::lerp_color(th.accent, th.tint, 0.18)
                        } else {
                            th.accent
                        },
                        th.on_accent,
                    )
                } else {
                    (if hover { th.active } else { th.field }, th.text)
                };
                p.rrect(b.r, 8.0, bg);
                let base = if b.r.h <= 24.0 { SMALL_BTN } else { f };
                let bf = if b.primary { base.bold() } else { base };
                let lw = p.measure(&b.label, bf);
                p.text_in(b.r, b.r.x + (b.r.w - lw) / 2.0, &b.label, bf, fg);
            }
        }
        (areas, buttons)
    }

    /// Desenha os painéis (por cima de tudo).
    pub(super) fn paint_extras(&self, p: &mut Painter) {
        self.paint_rescue(p);
        self.paint_sheet(p);
        self.paint_fill(p);
        self.paint_picker(p);
        self.paint_finder(p);
        let _ = self.panel_buttons(Some(p));
    }

    /// O mouse está sobre um painel? Atualiza o hover dos botões.
    pub(super) fn x_mouse_move(&mut self, x: f32, y: f32) -> bool {
        if self.drag_move(x, y) {
            return true;
        }
        let in_finder = self.finder_move(x, y)
            || self.picker_move(x, y)
            || self.fill_move(x, y)
            || self.sheet_move(x, y)
            || self.rescue_move(x, y);
        let (areas, buttons) = self.panel_buttons(None);
        let over = in_finder || areas.iter().any(|a| a.contains(x, y));
        let hover = buttons
            .iter()
            .rev()
            .find(|b| b.r.contains(x, y))
            .map(|b| b.id);
        let mut changed = hover != self.x.hover;
        self.x.hover = hover;
        if let Some(m) = &mut self.x.menu {
            let g = Geom::new(1.0, 1.0, 0, false, false, &self.cfg.metrics);
            let r = menu_rect(m, &g);
            let idx = (r.contains(x, y))
                .then(|| ((y - r.y - 6.0) / 30.0).max(0.0) as usize)
                .filter(|&i| m.items.get(i).is_some_and(|it| it.action.is_some()));
            if idx != m.hover {
                m.hover = idx;
                changed = true;
            }
        }
        // Com um menu aberto, só ele vê o ponteiro.
        let over = over || self.x.menu.is_some();
        if changed {
            self.redraw();
        }
        if over && self.mouse_in_page {
            self.mouse_in_page = false;
            self.send_input(InputEvent::MouseLeave, false);
        }
        if over && self.hover != Hit::None {
            self.hover = Hit::None;
            self.update_cursor();
            self.redraw();
        }
        over
    }

    /// Clique: painéis primeiro; depois botões próprios da barra lateral.
    pub(super) fn x_click(&mut self, button: MouseButton) -> bool {
        let (x, y) = self.mouse;
        if self.finder_click(button) {
            return true;
        }
        let (areas, buttons) = self.panel_buttons(None);
        if !areas.iter().any(|a| a.contains(x, y))
            && self.x.menu.is_none()
            && (self.picker_click(button)
                || self.fill_click(button)
                || self.sheet_click(button)
                || self.rescue_click(button))
        {
            return true;
        }
        // Menu próprio.
        if let Some(m) = &self.x.menu {
            let g = self.geom();
            let r = menu_rect(m, &g);
            let action = (button == MouseButton::Left && r.contains(x, y))
                .then(|| ((y - r.y - 6.0) / 30.0).max(0.0) as usize)
                .and_then(|i| m.items.get(i))
                .and_then(|it| it.action.clone());
            let inside = r.contains(x, y);
            self.x.menu = None;
            self.redraw();
            if let Some(a) = action {
                self.run_menu_action(a);
            }
            if inside {
                return true;
            }
        }
        let hit_button = buttons
            .iter()
            .rev()
            .find(|b| b.r.contains(x, y))
            .map(|b| b.id);
        if let Some(id) = hit_button {
            if button == MouseButton::Left {
                self.on_panel_button(id);
            }
            return true;
        }
        if areas.iter().any(|a| a.contains(x, y)) {
            return true;
        }
        // Clique fora fecha os painéis (e segue normalmente).
        let had = self.x.bm_editor.is_some()
            || self.x.site.is_some()
            || self.x.dl_panel
            || self.x.ws_rename.is_some();
        if had {
            let keep_star = self.hit(x, y) == Hit::Bookmark && self.x.bm_editor.is_some();
            let keep_site = matches!(
                self.hit(x, y),
                Hit::Extra(XHit::SiteInfo) | Hit::Badge(super::badges::Badge::Shield)
            ) && self.x.site.is_some();
            let keep_dl = self.x.dl_panel && self.hit(x, y) == Hit::Downloads;
            if keep_star || keep_site || keep_dl {
                // O próprio botão fecha (toggle) adiante.
            } else {
                self.close_panels();
                self.redraw();
            }
        }
        self.sidebar_click(button)
    }

    fn on_panel_button(&mut self, id: u32) {
        let active = (!self.tabs.is_empty()).then(|| self.tabs.active().id);
        match id {
            btn::PERM_ALLOW | btn::PERM_BLOCK => {
                if let Some(t) = active {
                    if let Some(pid) = self.prompt_id(t) {
                        permissions::lock().answer(pid, id == btn::PERM_ALLOW);
                    }
                    if self.x.site.is_some() {
                        self.refresh_site_panel();
                    }
                }
            }
            btn::PERM_CLOSE => {
                if let Some(t) = active {
                    if let Some(pid) = self.prompt_id(t) {
                        permissions::lock().dismiss(pid);
                    }
                }
            }
            btn::POP_OPEN => {
                if let Some(t) = active {
                    let list = self.x.popups.remove(&t).unwrap_or_default();
                    for u in list {
                        self.open_child_tab(t, &u);
                    }
                }
            }
            btn::POP_ALWAYS => {
                if let Some(t) = active {
                    let origin = self
                        .tabs
                        .get(t)
                        .map(|x| permissions::origin_of(x.url()))
                        .unwrap_or_default();
                    permissions::lock().set(&origin, Kind::Popups, Setting::Allow);
                    let list = self.x.popups.remove(&t).unwrap_or_default();
                    for u in list {
                        self.open_child_tab(t, &u);
                    }
                }
            }
            btn::POP_CLOSE => {
                if let Some(t) = active {
                    self.x.popups.remove(&t);
                }
            }
            btn::BM_DONE => self.close_bookmark_editor(),
            btn::BM_REMOVE => {
                if let Some(ed) = self.x.bm_editor.take() {
                    bookmarks::lock().remove(ed.id);
                    crate::notify::send(Notice::Bookmarks);
                }
            }
            btn::BM_NAME => {}
            id if (btn::BM_FOLDER..btn::SITE_PERM).contains(&id) => {
                let k = (id - btn::BM_FOLDER) as usize;
                let folders = bookmarks::lock().folders();
                if let (Some(ed), Some(f)) = (self.x.bm_editor.as_mut(), folders.get(k)) {
                    ed.folder = f.0;
                }
            }
            btn::SITE_CLOSE => self.x.site = None,
            btn::SITE_SHIELD => {
                if let Some(url) = self.x.site.as_ref().map(|s| s.url.clone()) {
                    crate::adblock::toggle_site(&url);
                    self.poll_settings();
                    self.refresh_site_panel();
                    self.reload();
                }
            }
            btn::SITE_CLEAR => {
                if let Some(s) = self.x.site.as_mut() {
                    internal_api::clear_site(&self.loader, &bare_host(&s.url));
                    // Com porta, a origem não é só `esquema://host`.
                    crate::storage::shared_storage().remove_origin(&s.origin);
                    permissions::lock().reset_origin(&s.origin);
                    s.cleared = true;
                    self.refresh_site_panel();
                    self.reload();
                }
            }
            id if (btn::SITE_PERM..btn::DL_ALL).contains(&id) => {
                let k = (id - btn::SITE_PERM) as usize;
                if let Some(s) = &self.x.site {
                    if let Some((kind, setting)) = s.perms.get(k).copied() {
                        // Permitido → bloqueado → perguntar (padrão) → permitido.
                        let next = match setting {
                            Setting::Allow => Setting::Block,
                            Setting::Block => Setting::Ask,
                            Setting::Ask => Setting::Allow,
                        };
                        let origin = s.origin.clone();
                        permissions::lock().set(&origin, kind, next);
                        if kind == Kind::Autoplay {
                            if let Some(t) = active {
                                self.sync_tab_audio(t);
                            }
                        }
                        self.refresh_site_panel();
                        // "Perguntar" some da lista; mantém a linha até fechar.
                        if let Some(s) = self.x.site.as_mut() {
                            if !s.perms.iter().any(|(k2, _)| *k2 == kind) {
                                s.perms.insert(k.min(s.perms.len()), (kind, next));
                            }
                        }
                    }
                }
            }
            btn::DL_ALL => {
                self.x.dl_panel = false;
                self.new_tab("about:downloads", false);
                self.blur_url();
            }
            id if id >= btn::DL_ACT => {
                let dl = ((id - btn::DL_ACT) / 8) as u64;
                let act = (id - btn::DL_ACT) % 8;
                let state = downloads::lock().get(dl).map(|i| i.state);
                let r = match (act, state) {
                    (0, Some(downloads::State::Completed)) => downloads::lock().open(dl),
                    (1, Some(downloads::State::Completed)) => downloads::lock().reveal(dl),
                    (0, Some(downloads::State::Paused | downloads::State::Failed)) => {
                        downloads::resume(dl);
                        Ok(())
                    }
                    (0, Some(downloads::State::Canceled)) => {
                        downloads::retry(dl);
                        Ok(())
                    }
                    (2, Some(downloads::State::InProgress))
                    | (0, Some(downloads::State::InProgress)) => {
                        downloads::pause(dl);
                        Ok(())
                    }
                    (3, _) => {
                        downloads::cancel(dl);
                        Ok(())
                    }
                    _ => Ok(()),
                };
                if let Err(e) = r {
                    self.push_toast("Não foi possível".into(), e, None, true);
                }
            }
            id if (btn::TOAST..btn::DL_ACT).contains(&id) => {
                let k = (id - btn::TOAST) as usize;
                if k < self.x.toasts.len() {
                    let t = self.x.toasts.remove(k);
                    if let Some(i) = t.tab.and_then(|tab| self.tabs.index_of(tab)) {
                        self.tabs.activate(i);
                        self.after_switch();
                    }
                }
            }
            btn::WS_OK => self.commit_ws_rename(),
            _ => {}
        }
        self.redraw();
    }

    // ================================================================ teclas

    /// Teclas: campos dos painéis e `Esc` (os atalhos ficam em `shortcuts.rs`).
    pub(super) fn x_key(&mut self, ev: &KeyEvent) -> bool {
        let ctrl = self.mods.control_key() || self.mods.super_key();
        if self.x.finder.is_some() {
            return self.finder_key(ev);
        }
        if self.x.menu.is_some() {
            if self.menu_key(ev) {
                return true;
            }
            // O teclado é do menu; um atalho o fecha e segue.
            if ctrl || self.mods.alt_key() {
                self.x.menu = None;
                self.redraw();
            } else if ev.logical_key != Key::Named(NamedKey::Escape) {
                return true;
            }
        }
        if self.x.menu.is_none() && self.picker_key(&ev.logical_key) {
            return true;
        }
        if self.x.menu.is_none() && self.fill_key(&ev.logical_key) {
            return true;
        }
        if !self.x_has_panel_field() && self.x.menu.is_none() && self.sheet_key(ev) {
            return true;
        }
        if let Some(ed) = self.x.bm_editor.as_mut() {
            match ed.name.key(ev, ctrl) {
                FieldKey::Enter | FieldKey::Escape => self.close_bookmark_editor(),
                FieldKey::Ignored => {
                    if let Key::Named(NamedKey::ArrowDown | NamedKey::ArrowUp) = ev.logical_key {
                        let n = bookmarks::lock().folders().len();
                        let down = matches!(ev.logical_key, Key::Named(NamedKey::ArrowDown));
                        ed.scroll = if down {
                            (ed.scroll + 1).min(n.saturating_sub(4))
                        } else {
                            ed.scroll.saturating_sub(1)
                        };
                    } else {
                        return false;
                    }
                }
                _ => {}
            }
            self.redraw();
            return true;
        }
        if let Some((_, f)) = self.x.ws_rename.as_mut() {
            match f.key(ev, ctrl) {
                FieldKey::Enter => self.commit_ws_rename(),
                FieldKey::Escape => self.x.ws_rename = None,
                FieldKey::Ignored => return false,
                _ => {}
            }
            self.redraw();
            return true;
        }
        if let Key::Named(NamedKey::Escape) = ev.logical_key {
            if self.x.menu.is_some()
                || self.x.site.is_some()
                || self.x.dl_panel
                || self.x.drag.is_some()
            {
                self.x.menu = None;
                self.x.site = None;
                self.x.dl_panel = false;
                self.x.drag = None;
                self.redraw();
                return true;
            }
        }
        false
    }

    /// Setas, Enter e Tab num menu aberto.
    fn menu_key(&mut self, ev: &KeyEvent) -> bool {
        let Some(m) = self.x.menu.as_mut() else {
            return false;
        };
        let n = m.items.len();
        let ok = |i: usize| m.items[i].action.is_some();
        let next = match &ev.logical_key {
            Key::Named(NamedKey::ArrowDown | NamedKey::Tab) => {
                let from = m.hover.map_or(0, |h| h + 1);
                (0..n).map(|k| (from + k) % n).find(|&i| ok(i))
            }
            Key::Named(NamedKey::ArrowUp) => {
                let from = m.hover.unwrap_or(0) + n - 1;
                (0..n).map(|k| (from + n - k) % n).find(|&i| ok(i))
            }
            Key::Named(NamedKey::Enter) => {
                let a = m.hover.and_then(|h| m.items[h].action.clone());
                self.x.menu = None;
                self.redraw();
                if let Some(a) = a {
                    self.run_menu_action(a);
                }
                return true;
            }
            _ => return false,
        };
        m.hover = next;
        self.redraw();
        true
    }

    /// Um painel com campo de texto está aberto?
    pub(super) fn x_has_field(&self) -> bool {
        self.x_has_panel_field() || self.x.finder.is_some() || self.sheet_typing()
    }

    fn x_has_panel_field(&self) -> bool {
        self.x.bm_editor.is_some() || self.x.ws_rename.is_some()
    }

    /// Texto do IME para o campo de um painel aberto.
    pub(super) fn x_commit_text(&mut self, s: &str) -> bool {
        if let Some(f) = self.x.finder.as_mut() {
            f.insert(s);
            return true;
        }
        let f = match (self.x.bm_editor.as_mut(), self.x.ws_rename.as_mut()) {
            (Some(ed), _) => &mut ed.name,
            (None, Some((_, f))) => f,
            _ => return self.sheet_insert(s),
        };
        f.text.insert_str(f.cursor, s);
        f.cursor += s.len();
        true
    }

    /// Onde o menu aberto está.
    pub(super) fn menu_area(&self) -> Option<Rect> {
        self.x.menu.as_ref().map(|m| menu_rect(m, &self.geom()))
    }

    /// Menu aberto pelo teclado: começa com o primeiro item escolhido.
    pub(super) fn menu_first(&mut self) {
        if let Some(m) = self.x.menu.as_mut() {
            m.hover = m.items.iter().position(|i| i.action.is_some());
        }
    }

    pub(super) fn open_menu(&mut self, x: f32, y: f32, items: Vec<MenuItem>) {
        self.close_panels();
        let (lw, lh) = self.logical_size();
        let h = items.len() as f32 * 30.0 + 12.0;
        // Com atalhos à direita o menu é mais largo.
        let wide = items.iter().any(|i| {
            i.action
                .as_ref()
                .is_some_and(|a| a.hint(&self.cfg.keymap).is_some())
        });
        let w = if wide { 306.0 } else { 236.0 };
        self.x.menu = Some(Menu {
            w,
            x: x.min(lw - w - 4.0).max(4.0),
            y: y.min(lh - h - 4.0).max(4.0),
            items,
            hover: None,
        });
        self.redraw();
    }
}

/// Host de verdade do endereço (sem `www.` cortado, sem porta nem
/// usuário), para certificados, cookies e exceções.
pub(super) fn bare_host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = auth.rsplit_once('@').map_or(auth, |(_, h)| h);
    let host = if let Some(v6) = host.strip_prefix('[') {
        v6.split(']').next().unwrap_or("")
    } else {
        host.split(':').next().unwrap_or("")
    };
    host.to_ascii_lowercase()
}

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

fn menu_rect(m: &Menu, _g: &Geom) -> Rect {
    Rect::new(m.x, m.y, m.w, m.items.len() as f32 * 30.0 + 12.0)
}

pub(super) fn panel_bg(p: &mut Painter, r: Rect, radius: f32) {
    let th = crate::theme::current();
    // Sombra suave em camadas e contorno.
    for (grow, a) in [(10.0, 10u8), (6.0, 18), (3.0, 26)] {
        p.rrect(
            Rect::new(
                r.x - grow,
                r.y - grow + 4.0,
                r.w + 2.0 * grow,
                r.h + 2.0 * grow,
            ),
            radius + grow,
            Color::rgba(0, 0, 0, if th.dark { a } else { a / 2 }),
        );
    }
    p.rrect(
        Rect::new(r.x - 1.0, r.y - 1.0, r.w + 2.0, r.h + 2.0),
        radius + 1.0,
        th.outline,
    );
    p.rrect(r, radius, th.popup);
}

/// Ícone do tipo de permissão, num quadrado da cor de destaque.
fn perm_icon(p: &mut Painter, r: Rect, kind: Kind, now: Instant) {
    let th = crate::theme::current();
    p.rrect(r, 9.0, th.accent.fade(0.2));
    let icon = kind.icon();
    let ir = Rect::new(r.x + r.w / 2.0 - 9.0, r.y + r.h / 2.0 - 9.0, 18.0, 18.0);
    icons::draw(p, icon, ir, th.accent, &IconState::IDLE, now);
}

pub(super) fn folder_icon(p: &mut Painter, x: f32, cy: f32, c: Color) {
    p.polyline(
        &[
            (x, cy + 5.0),
            (x, cy - 5.0),
            (x + 5.0, cy - 5.0),
            (x + 6.5, cy - 3.0),
            (x + 13.0, cy - 3.0),
            (x + 13.0, cy + 5.0),
            (x, cy + 5.0),
        ],
        1.4,
        c,
    );
}

/// Ações de um download no painel: `(código, rótulo)`. Código 0 é a
/// principal.
fn dl_actions(it: &downloads::Item) -> Vec<(u8, &'static str)> {
    use downloads::State::*;
    match it.state {
        InProgress => vec![(2, "Pausar"), (3, "Cancelar")],
        Paused => vec![(0, "Retomar"), (3, "Cancelar")],
        Failed => vec![(0, "Tentar de novo"), (3, "Cancelar")],
        Canceled => vec![(0, "Baixar de novo")],
        Completed if it.path.exists() => vec![(0, "Abrir"), (1, "Pasta")],
        Completed => vec![],
    }
}

fn paint_download_row(p: &mut Painter, r: Rect, it: &downloads::Item, text_w: f32) {
    let th = crate::theme::current();
    let f = FontSpec::new(12.5);
    let small = FontSpec::new(11.0);
    let ext = it
        .name()
        .rsplit_once('.')
        .map(|(_, e)| e.to_uppercase())
        .filter(|e| e.len() <= 4)
        .unwrap_or_else(|| "ARQ".into());
    let icon = Rect::new(r.x, r.y + 4.0, 30.0, 36.0);
    p.rrect(icon, 6.0, th.accent.fade(0.16));
    let ew = p.measure(&ext, FontSpec::new(8.5).bold());
    p.text(
        icon.x + (30.0 - ew) / 2.0,
        icon.bottom() - 7.0,
        &ext,
        FontSpec::new(8.5).bold(),
        th.accent,
    );
    let name = p.ellipsize(&it.name(), f, text_w.max(40.0));
    p.text(r.x + 40.0, r.y + 16.0, &name, f, th.text);
    use downloads::State::*;
    let status = match it.state {
        InProgress => {
            let mut s = match it.total {
                Some(t) => format!(
                    "{} de {}",
                    downloads::human_size(it.received),
                    downloads::human_size(t)
                ),
                None => downloads::human_size(it.received),
            };
            if it.speed > 1.0 {
                s.push_str(&format!(" · {}/s", downloads::human_size(it.speed as u64)));
            }
            if let Some(e) = it.eta() {
                s.push_str(&format!(" · {}", eta_text(e)));
            }
            s
        }
        Paused => "Pausado".into(),
        Failed => format!("Falhou: {}", it.error.as_deref().unwrap_or("erro")),
        Canceled => "Cancelado".into(),
        Completed if it.path.exists() => format!(
            "Concluído · {}",
            downloads::human_size(it.total.unwrap_or(it.received))
        ),
        Completed => "Arquivo apagado ou movido".into(),
    };
    let col = match it.state {
        Failed => th.danger(),
        Completed => th.secure,
        _ => th.dim,
    };
    let status = p.ellipsize(&status, small, text_w.max(40.0));
    p.text(r.x + 40.0, r.y + 31.0, &status, small, col);
    if matches!(it.state, InProgress | Paused | Failed) {
        let track = Rect::new(r.x + 40.0, r.y + 50.0, r.w - 44.0, 3.0);
        p.rrect(track, 1.5, th.field);
        let frac = it.fraction().unwrap_or(0.05).clamp(0.02, 1.0);
        p.rrect(
            Rect::new(track.x, track.y, track.w * frac, 3.0),
            1.5,
            if it.state == InProgress {
                th.accent
            } else {
                th.dim
            },
        );
    }
}

fn eta_text(s: u64) -> String {
    if s < 60 {
        format!("{s} s")
    } else if s < 3600 {
        format!("{} min", s.div_ceil(60))
    } else {
        format!("{} h {} min", s / 3600, (s % 3600) / 60)
    }
}

fn paint_site_panel(p: &mut Painter, r: Rect, s: &SitePanel) {
    let th = crate::theme::current();
    let now = Instant::now();
    let bold = FontSpec::new(14.0).bold();
    let f = FontSpec::new(12.5);
    let small = FontSpec::new(11.5);
    panel_bg(p, r, 14.0);
    let host = p.ellipsize(&s.host, bold, r.w - 60.0);
    p.text(r.x + 16.0, r.y + 28.0, &host, bold, th.text);
    // Segurança.
    let secure = s.url.starts_with("https://");
    let trusted = s.cert.as_ref().map_or(true, |c| c.trusted);
    let warn = s.suspect.as_ref().map(|w| w.short());
    let (color, title, detail) = if let Some(w) = &warn {
        (th.danger(), "Endereço suspeito", w.as_str())
    } else if !secure {
        (
            th.warning(),
            "Conexão não segura",
            "Não envie senhas ou cartões: o que você digita pode ser lido no caminho.",
        )
    } else if !trusted {
        (
            th.danger(),
            "Certificado não confiável",
            "Você abriu uma exceção para este site nesta sessão.",
        )
    } else {
        (
            th.secure,
            "Conexão segura",
            "As informações enviadas são criptografadas.",
        )
    };
    let row = Rect::new(r.x + 12.0, r.y + 42.0, r.w - 24.0, 54.0);
    p.rrect(row, 10.0, color.fade(0.12));
    let icon = if warn.is_some() {
        Icon::Warning
    } else if !secure {
        Icon::LockOpen
    } else if trusted {
        Icon::Lock
    } else {
        Icon::Warning
    };
    let ir = Rect::new(row.x + 8.0, row.y + 10.0, 16.0, 16.0);
    icons::draw(p, icon, ir, color, &IconState::IDLE, now);
    p.text(
        row.x + 30.0,
        row.y + 22.0,
        title,
        FontSpec::new(13.0).bold(),
        color,
    );
    let d = p.ellipsize(detail, small, row.w - 40.0);
    p.text(row.x + 30.0, row.y + 40.0, &d, small, th.dim);
    // Certificado.
    let mut y = r.y + 114.0;
    match &s.cert {
        Some(c) if secure => {
            let who = format!(
                "Emitido para {} por {}",
                if c.subject.is_empty() {
                    "?"
                } else {
                    &c.subject
                },
                if c.issuer_org.is_empty() {
                    &c.issuer
                } else {
                    &c.issuer_org
                }
            );
            let who = p.ellipsize(&who, small, r.w - 32.0);
            p.text(r.x + 16.0, y, &who, small, th.text);
            let valid = format!("Válido de {} até {}", date(c.not_before), date(c.not_after));
            p.text(r.x + 16.0, y + 17.0, &valid, small, th.dim);
        }
        _ if secure => p.text(r.x + 16.0, y, "Certificado ainda não lido", small, th.dim),
        _ => p.text(r.x + 16.0, y, "Sem certificado (HTTP)", small, th.dim),
    }
    y += 40.0;
    let cookies = match s.cookies {
        0 => "Nenhum cookie deste site".to_string(),
        1 => "1 cookie deste site".to_string(),
        n => format!("{n} cookies deste site"),
    };
    p.text(r.x + 16.0, y, &cookies, f, th.text);
    // Bloqueador de anúncios.
    if let Some(sh) = &s.shield {
        let y = r.y + SITE_PERMS_Y - 14.0;
        let st = IconState {
            active: if sh.on { 1.0 } else { 0.0 },
            ..IconState::IDLE
        };
        let col = if sh.on { th.accent } else { th.dim };
        icons::draw(
            p,
            Icon::Shield,
            Rect::new(r.x + 15.0, y + 3.0, 17.0, 17.0),
            col,
            &st,
            now,
        );
        let title = match (sh.on, sh.count) {
            (false, _) => "Bloqueador desligado".to_string(),
            (true, 0) => "Nada bloqueado".to_string(),
            (true, 1) => "1 pedido bloqueado".to_string(),
            (true, n) => format!("{n} pedidos bloqueados"),
        };
        p.text(r.x + 38.0, y + 16.0, &title, f, th.text);
        let hosts: Vec<String> = sh
            .hosts
            .iter()
            .take(6)
            .map(|(h, n)| {
                if *n > 1 {
                    format!("{h} ({n})")
                } else {
                    h.clone()
                }
            })
            .collect();
        let line = match (sh.on, hosts.is_empty()) {
            (false, _) => "Anúncios e rastreadores deste site carregam.".to_string(),
            (true, true) => "Nenhum anúncio ou rastreador nesta página.".to_string(),
            _ => hosts.join(", "),
        };
        let line = p.ellipsize(&line, small, r.w - 54.0);
        p.text(r.x + 38.0, y + 34.0, &line, small, th.dim);
    }
    // Permissões.
    p.text(
        r.x + 16.0,
        r.y + s.perms_y() - 8.0,
        "Permissões",
        small,
        th.dim,
    );
    let mut y = r.y + s.perms_y();
    if s.perms.is_empty() {
        p.text_in(
            Rect::new(r.x, y, r.w, 26.0),
            r.x + 16.0,
            "Nenhuma permissão concedida ou bloqueada",
            small,
            th.dim,
        );
    }
    for (kind, _) in &s.perms {
        p.text_in(
            Rect::new(r.x, y, r.w, 26.0),
            r.x + 16.0,
            kind.label(),
            f,
            th.text,
        );
        y += 30.0;
    }
}

/// "20/12/2026".
fn date(ts: i64) -> String {
    if ts <= 0 {
        return "?".into();
    }
    let (y, m, d) = crate::history::civil(ts.div_euclid(86_400));
    format!("{d:02}/{m:02}/{y}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_host_keeps_www_and_drops_port() {
        assert_eq!(
            bare_host("https://www.Exemplo.com:8443/a?b"),
            "www.exemplo.com"
        );
        assert_eq!(bare_host("http://user:pw@host.test/"), "host.test");
        assert_eq!(bare_host("https://[::1]:8080/"), "::1");
    }

    #[test]
    fn download_actions_follow_state() {
        let it = |state| downloads::Item {
            id: 1,
            url: "https://a.test/f.zip".into(),
            referrer: None,
            path: std::path::PathBuf::from("Z:/nao-existe/f.zip"),
            mime: String::new(),
            received: 0,
            total: None,
            state,
            error: None,
            started: 0,
            finished: None,
            etag: None,
            last_modified: None,
            speed: 0.0,
            control: Default::default(),
        };
        use downloads::State::*;
        assert_eq!(
            dl_actions(&it(InProgress)),
            [(2, "Pausar"), (3, "Cancelar")]
        );
        assert_eq!(dl_actions(&it(Paused))[0], (0, "Retomar"));
        assert_eq!(dl_actions(&it(Failed))[0], (0, "Tentar de novo"));
        assert!(
            dl_actions(&it(Completed)).is_empty(),
            "arquivo sumiu: sem abrir"
        );
        assert_eq!(eta_text(42), "42 s");
        assert_eq!(eta_text(125), "3 min");
        assert_eq!(eta_text(3725), "1 h 2 min");
    }
}
