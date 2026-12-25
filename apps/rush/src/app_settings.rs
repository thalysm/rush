//! As configurações no navegador em execução: tema e medidas da interface,
//! atalhos, preferências da rede e das páginas, sessão, início, canal das
//! páginas internas (`about:settings`) e limpeza na saída.
//!
//! Módulo filho de `app.rs` (vê os campos do `App`); o `App` só guarda um
//! [`Prefs`] e chama os ganchos daqui.

use std::cell::RefCell;
use std::sync::mpsc::Receiver;
use std::sync::Arc;

use rush_core::TabId;
use rush_ipc::{RendererPrefs, ToRenderer};
use winit::event::{ElementState, KeyEvent};
use winit::keyboard::{Key, NamedKey};

use super::{App, TabContent, UserEvent, ZOOM_MAX, ZOOM_MIN};
use crate::json::Json;
use crate::omnibox::keyword::{self, Scope};
use crate::privileged::{self, Meta, Request};
use crate::session::{self, SavedTab, Session};
use crate::settings::{self, Autoplay, Settings, StartupMode, ThemeMode};
use crate::shortcuts::{self, Action, Keymap};
use crate::theme::{self, Backdrop, Theme};
use crate::ui::Metrics;

/// Gravação de atalho pedida por uma página de configurações.
struct Recording {
    tab: TabId,
    id: f64,
    action: Action,
}

/// O estado das configurações dentro do `App`.
pub struct Prefs {
    pub s: Arc<Settings>,
    rx: Receiver<Arc<Settings>>,
    pub theme: Theme,
    pub metrics: Metrics,
    pub keymap: Keymap,
    /// Fundo da janela (degradê ou papel de parede) com cache.
    pub backdrop: RefCell<Backdrop>,
    /// O que as abas têm agora (com "seguir o sistema", o tema muda sem as
    /// configurações mudarem).
    sent: RendererPrefs,
    recording: Option<Recording>,
    session_dirty: bool,
    /// Famílias instaladas (para a escolha de fontes), lidas uma vez.
    fonts: Vec<String>,
}

impl Prefs {
    pub fn load(fonts: &rush_text::Fonts) -> Prefs {
        let store = settings::store();
        let s = store.get();
        let theme = Theme::from_settings(&s, s.dark());
        theme::set_current(theme);
        Prefs {
            rx: store.watch(),
            theme,
            metrics: Metrics::from_settings(&s),
            keymap: Keymap::from_settings(&s.shortcuts),
            backdrop: RefCell::new(Backdrop::default()),
            sent: renderer_prefs_of(&s),
            recording: None,
            session_dirty: false,
            fonts: fonts.installed_families(),
            s,
        }
    }

    pub fn default_zoom(&self) -> f32 {
        (self.s.content.default_zoom as f32 / 100.0).clamp(ZOOM_MIN, ZOOM_MAX)
    }

    pub fn new_tab_url(&self) -> String {
        self.s.new_tab_url().to_string()
    }

    /// Tema da barra de título (`None`: segue o sistema).
    pub fn window_theme(&self) -> Option<winit::window::Theme> {
        match self.s.appearance.theme {
            ThemeMode::System => None,
            _ if self.theme.dark => Some(winit::window::Theme::Dark),
            _ => Some(winit::window::Theme::Light),
        }
    }

    pub fn renderer_prefs(&self) -> RendererPrefs {
        renderer_prefs_of(&self.s)
    }

    pub fn mark_session(&mut self) {
        self.session_dirty = true;
    }

    /// Algo da sessão mudou desde a última pergunta?
    pub fn take_session_dirty(&mut self) -> bool {
        std::mem::take(&mut self.session_dirty)
    }
}

impl App {
    // ---------------------------------------------------------- aplicar

    /// Lê mudanças das configurações (de qualquer lugar do processo) e
    /// aplica. Barato quando nada mudou.
    pub(super) fn poll_settings(&mut self) {
        let mut latest = None;
        while let Ok(s) = self.cfg.rx.try_recv() {
            latest = Some(s);
        }
        if let Some(s) = latest {
            self.apply_settings(s);
        }
    }

    /// Aplica tudo: interface, rede, páginas e as abas internas abertas.
    pub(super) fn apply_settings(&mut self, s: Arc<Settings>) {
        let old = std::mem::replace(&mut self.cfg.s, s.clone());
        self.cfg.theme = Theme::from_settings(&s, s.dark());
        theme::set_current(self.cfg.theme);
        self.cfg.metrics = Metrics::from_settings(&s);
        self.cfg.keymap = Keymap::from_settings(&s.shortcuts);
        self.apply_runtime_prefs();
        if old.content.default_zoom != s.content.default_zoom {
            self.refresh_zoom();
        }
        if old.appearance.start_compact != s.appearance.start_compact {
            self.compact = s.appearance.start_compact;
            self.peek = false;
        }
        if let Some(w) = &self.win {
            w.window.set_theme(self.cfg.window_theme());
        }
        if old.appearance.top_bar != s.appearance.top_bar {
            self.apply_top_bar();
        }
        let prefs = self.cfg.renderer_prefs();
        if prefs != self.cfg.sent {
            self.cfg.sent = prefs.clone();
            for t in self.tabs.iter() {
                let Some(c) = t.content.as_ref() else {
                    continue;
                };
                for h in c.host.iter().chain(c.frames.hosts()) {
                    h.send(&ToRenderer::Prefs(prefs.clone()));
                }
            }
        }
        if old.spell.words != s.spell.words || old.privacy.languages != s.privacy.languages {
            self.spell_again();
        }
        self.push_state();
        self.page_valid = false;
        self.sync_visibility();
        self.redraw();
    }

    /// Rede, regras de conteúdo e movimento (no processo do navegador e na
    /// HUD: com movimento reduzido as molas pulam para o alvo).
    pub(super) fn apply_runtime_prefs(&mut self) {
        let s = &self.cfg.s;
        self.loader.net.set_prefs(rush_net::NetPrefs {
            accept_language: s.accept_language(),
            gpc: s.privacy.send_gpc,
            dnt: s.privacy.send_dnt,
            // O nível rigoroso do bloqueador inclui os cookies de terceiros.
            block_third_party_cookies: s.privacy.block_third_party_cookies
                || s.privacy.adblock == settings::AdblockLevel::Strict,
            isolate_third_party_cookies: s.privacy.isolate_third_party_cookies
                || crate::profile::is_private(),
            strip_tracking: s.privacy.strips_tracking(),
            doh: s.privacy.doh(),
        });
        crate::adblock::apply(s, &self.loader);
        crate::spell::configure(&s.privacy.languages, &s.spell.words);
        crate::policy::set_images(s.content.images);
        crate::policy::set_autoplay_blocked(s.content.autoplay == Autoplay::Block);
        let reduced = s.still();
        rush_engine::set_prefers_reduced_motion(reduced);
        crate::icons::set_reduced_motion(reduced);
        self.ui_anim.reduced_motion = reduced;
    }

    /// O Windows mudou: tema claro ou escuro (com "seguir o sistema"), alto
    /// contraste, animações. A janela pergunta também ao voltar a ser usada,
    /// porque nem toda mudança avisa.
    pub(super) fn on_system_theme(&mut self) {
        let s = &self.cfg.s;
        if self.cfg.theme != Theme::from_settings(s, s.dark())
            || self.cfg.sent != self.cfg.renderer_prefs()
        {
            let s = self.cfg.s.clone();
            self.apply_settings(s);
        }
    }

    // ------------------------------------------------- canal das páginas

    pub(super) fn state_for(&self, s: &Settings) -> String {
        let theme = Theme::from_settings(s, s.dark());
        privileged::state_message(
            s,
            &theme,
            &Meta {
                fonts: &self.cfg.fonts,
                first_run: settings::store().first_run(),
                profile: crate::internal::profile_dir(),
            },
        )
    }

    /// Manda o estado atual para todas as abas internas abertas.
    fn push_state(&self) {
        let mut msg = None;
        for t in self.tabs.iter() {
            if !privileged::is_privileged(t.url()) {
                continue;
            }
            if let Some(h) = t.content.as_ref().and_then(|c| c.host.as_ref()) {
                if crate::reader::is_reader(t.url()) {
                    let m = crate::reader::state_message(&self.cfg.s, &self.cfg.theme);
                    h.send(&ToRenderer::Privileged(m));
                    continue;
                }
                if crate::newtab::is_home(t.url()) {
                    let m = crate::newtab::state_message(&self.cfg.s, &self.cfg.theme);
                    h.send(&ToRenderer::Privileged(m));
                    continue;
                }
                let m = msg.get_or_insert_with(|| self.state_for(&self.cfg.s));
                h.send(&ToRenderer::Privileged(m.clone()));
            }
        }
        // Os painéis das ferramentas de desenvolvedor seguem o tema.
        let m = msg.unwrap_or_else(|| self.state_for(&self.cfg.s));
        self.devtools_push_state(&m);
    }

    /// Manda uma mensagem a uma aba, se ela ainda está numa página interna.
    pub(super) fn send_privileged(&self, tab: TabId, msg: String) {
        let Some(t) = self.tabs.iter().find(|t| t.id == tab) else {
            return;
        };
        if !privileged::is_privileged(t.url()) {
            return;
        }
        if let Some(h) = t.content.as_ref().and_then(|c| c.host.as_ref()) {
            h.send(&ToRenderer::Privileged(msg));
        }
    }

    /// Pedido de uma página interna (o `Host` já conferiu a trava do processo).
    pub(super) fn on_privileged(&mut self, tab: TabId, text: String) {
        let Some(url) = self
            .tabs
            .iter()
            .find(|t| t.id == tab)
            .map(|t| t.url().to_string())
            .filter(|u| privileged::is_privileged(u))
        else {
            return;
        };
        let Some(req) = Request::parse(&text) else {
            return;
        };
        // O modo leitura mostra texto de sites: só mexe no que é dele.
        if crate::reader::is_reader(&url) && !crate::reader::may_send(&req) {
            let r = privileged::reply(req.id, Err("não permitido".into()));
            self.send_privileged(tab, r);
            return;
        }
        let home = crate::newtab::is_home(&url);
        if home && !crate::newtab::may_send(&req) {
            let r = privileged::reply(req.id, Err("não permitido".into()));
            self.send_privileged(tab, r);
            return;
        }
        // Permissões dos sites (lista, revogar): decisões no perfil.
        if let Some(r) = privileged::handle_permissions_op(Some(&url), &req) {
            self.send_privileged(tab, r);
            return;
        }
        if let Some(r) = privileged::handle_zoom_op(Some(&url), &req) {
            self.send_privileged(tab, r);
            return;
        }
        let store = settings::store();
        if let Some(out) = privileged::handle_settings_op(store, &req, |s| self.state_for(s)) {
            for m in out {
                // `set`/`reset`: o estado novo vai para todas as abas
                // internas quando as configurações são aplicadas.
                if req.op == "hello" && crate::reader::is_reader(&url) {
                    self.send_privileged(
                        tab,
                        crate::reader::state_message(&self.cfg.s, &self.cfg.theme),
                    );
                } else if req.op == "hello" && home {
                    self.send_privileged(
                        tab,
                        crate::newtab::state_message(&self.cfg.s, &self.cfg.theme),
                    );
                } else if req.op == "hello" || m.starts_with(r#"{"type":"reply""#) {
                    self.send_privileged(tab, m);
                }
            }
            self.poll_settings();
            return;
        }
        let id = req.id;
        let reply = |r: Result<Json, String>| privileged::reply(id, r);
        match req.op.as_str() {
            // `about:devtools` aberto como aba comum: o protocolo só existe
            // no painel encaixado (F12).
            "devtools" => {
                self.send_privileged(
                    tab,
                    reply(Err("abra as ferramentas de desenvolvedor com F12".into())),
                );
            }
            "recordShortcut" => {
                let Some(action) = req.str("action").and_then(Action::from_key) else {
                    self.send_privileged(tab, reply(Err("ação desconhecida".into())));
                    return;
                };
                if let Some(old) = self.cfg.recording.take() {
                    self.send_privileged(old.tab, privileged::reply(old.id, Err(String::new())));
                }
                self.cfg.recording = Some(Recording { tab, id, action });
            }
            "cancelRecording" => {
                if let Some(old) = self.cfg.recording.take() {
                    self.send_privileged(old.tab, privileged::reply(old.id, Err(String::new())));
                }
                self.send_privileged(tab, reply(Ok(Json::Bool(true))));
            }
            "pickFolder" | "pickWallpaper" => {
                let folder = req.op == "pickFolder";
                let proxy = self.proxy.clone();
                let _ = std::thread::Builder::new()
                    .name("rush-dialogo".into())
                    .spawn(move || {
                        let path = if folder {
                            rush_sys::pick_folder_dialog("Pasta de downloads")
                        } else {
                            rush_sys::open_file_dialog("image/*", false)
                                .into_iter()
                                .next()
                        };
                        let value = path.map_or(Json::Null, |p| Json::str(p.display().to_string()));
                        let _ = proxy.send_event(UserEvent::PrivilegedReply {
                            tab,
                            text: privileged::reply(id, Ok(value)),
                        });
                    });
            }
            "dictionaries" => {
                let (id, proxy) = (req.id, self.proxy.clone());
                crate::spell::languages(move |l| {
                    let list = l.into_iter().map(Json::Str).collect();
                    let text = privileged::reply(id, Ok(Json::Arr(list)));
                    let _ = proxy.send_event(UserEvent::PrivilegedReply { tab, text });
                });
            }
            "browserStatus" => {
                self.send_privileged(tab, reply(Ok(crate::default_browser::status_json())));
            }
            "makeDefault" => {
                self.send_privileged(tab, reply(crate::default_browser::make_default()));
            }
            "unregisterBrowser" => {
                self.send_privileged(tab, reply(crate::default_browser::unregister()));
            }
            "clearNow" => {
                let what: Vec<String> = req
                    .body
                    .get("what")
                    .and_then(Json::as_array)
                    .unwrap_or(&[])
                    .iter()
                    .filter_map(Json::as_str)
                    .map(str::to_string)
                    .collect();
                for w in &what {
                    self.clear_data(w);
                }
                self.send_privileged(tab, reply(Ok(Json::Bool(true))));
            }
            "finishWelcome" => {
                settings::store().flush();
                let home = self.cfg.s.startup.home_page.clone();
                self.send_privileged(tab, reply(Ok(Json::Bool(true))));
                self.navigate_tab(tab, home, true);
            }
            "allowHttp" => {
                let url = req.str("url").unwrap_or("").to_string();
                if !url.starts_with("http://") {
                    self.send_privileged(tab, reply(Err("endereço inválido".into())));
                    return;
                }
                crate::policy::allow_http(&url);
                self.navigate_tab(tab, url, false);
            }
            "call" if req.str("method") == Some("reader.exit") => {
                if self.is_active(tab) {
                    self.toggle_reader();
                }
            }
            "back" => {
                if self.is_active(tab) {
                    self.back();
                }
            }
            "search" if home => {
                let text = req.str("text").unwrap_or("");
                let url = match keyword::split(text, &self.cfg.s.search.keywords) {
                    Some((Scope::Site(k), q)) => k.search(q),
                    // `@historico banco` não é para sair daqui.
                    Some(_) => return,
                    None => self.resolve_typed(text),
                };
                if super::navigable(&url) {
                    self.navigate_tab(tab, url, true);
                }
            }
            "omni" | "omniGo" | "omniCopy" | "omniForget" | "omniAsk" if home => {
                self.home_omni(tab, &req);
            }
            "resume" if home => self.shared.ask(super::windows::Request::Resume),
            "open" => {
                let url = req.str("url").unwrap_or("").to_string();
                if privileged::is_privileged(&url) || super::navigable(&url) {
                    self.navigate_tab(tab, url, true);
                } else {
                    self.send_privileged(tab, reply(Err("endereço não permitido".into())));
                }
            }
            _ => self.send_privileged(
                tab,
                reply(Err(format!("operação desconhecida: {}", req.op))),
            ),
        }
    }

    /// Apaga cookies, cache ou histórico.
    pub(super) fn clear_data(&mut self, what: &str) {
        match what {
            "cookies" => {
                self.loader.net.clear_cookies();
                crate::site_data::clear(None, None);
            }
            "cache" => self.loader.net.clear_cache(),
            "history" => {
                crate::history::lock().remove_range(0, u64::MAX);
                crate::import::history_cleared();
                crate::notify::send(crate::notify::Notice::History);
                self.omni.clear();
                self.shared.closed.borrow_mut().clear();
                crate::session::forget_previous();
                crate::newtab::take_previous();
                crate::newtab::history_cleared();
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ teclas

    /// Atalhos do navegador (tabela das configurações) e gravação de
    /// atalho. Devolve `true` se a tecla foi usada.
    pub(super) fn shortcut_key(&mut self, ev: &KeyEvent) -> bool {
        if ev.state != ElementState::Pressed {
            return false;
        }
        if self.cfg.recording.is_some() {
            if matches!(ev.logical_key, Key::Named(NamedKey::Escape)) {
                if let Some(r) = self.cfg.recording.take() {
                    self.send_privileged(r.tab, privileged::reply(r.id, Err(String::new())));
                }
                return true;
            }
            let Some(chord) = shortcuts::chord_of(&ev.logical_key, self.mods) else {
                return true; // só modificador: espera a tecla
            };
            if let Some(r) = self.cfg.recording.take() {
                // Conflito com outra ação é erro (a página mostra qual).
                let mut map = self.cfg.s.shortcuts.clone();
                let res = shortcuts::assign(&mut map, r.action, &chord, false)
                    .map_err(|e| format!("{}: {e}", chord.format()))
                    .map(|()| {
                        settings::store().update(|s| s.shortcuts = map);
                        Json::str(chord.format())
                    });
                self.send_privileged(r.tab, privileged::reply(r.id, res));
                self.poll_settings();
            }
            return true;
        }
        let Some(chord) = shortcuts::chord_of(&ev.logical_key, self.mods) else {
            return false;
        };
        let Some(action) = self.cfg.keymap.lookup(&chord) else {
            return false;
        };
        if self.offer_shortcut(action) {
            return false;
        }
        self.run_action(action);
        true
    }

    pub(super) fn run_action(&mut self, a: Action) {
        if self.devtools_action(a) {
            return;
        }
        // O botão da HUD equivalente afunda (e o recarregar gira).
        self.tap_for_action(a);
        if !matches!(a, Action::NextArea | Action::PrevArea) {
            self.x.ring = None;
        }
        match a {
            Action::FocusAddress => self.focus_url(),
            Action::NextArea => self.cycle_area(false),
            Action::PrevArea => self.cycle_area(true),
            Action::NewTab => {
                let u = self.cfg.new_tab_url();
                self.new_tab(&u, true);
            }
            Action::ReopenTab => self.reopen_closed_tab(),
            Action::CloseTab => {
                if !self.tabs.is_empty() {
                    let i = self.tabs.active_index();
                    self.close_tab(i);
                }
            }
            Action::NextTab | Action::PrevTab => {
                self.tabs
                    .activate_next(if a == Action::NextTab { 1 } else { -1 });
                self.after_switch();
            }
            Action::Back => self.back(),
            Action::Forward => self.forward(),
            Action::Reload => self.reload(),
            Action::ReloadFresh => self.reload_fresh(),
            Action::SavePage => self.save_page(),
            Action::OpenFile => self.open_file(),
            Action::Home => self.go_home(),
            Action::Find => self.open_find(),
            Action::ZoomIn => self.zoom_by(1),
            Action::ZoomOut => self.zoom_by(-1),
            Action::ZoomReset => self.zoom_reset(),
            Action::ToggleCompact => {
                self.compact = !self.compact;
                self.peek = false;
                self.redraw();
            }
            Action::Bookmark => self.toggle_bookmark(),
            Action::Settings => self.open_settings(),
            Action::History => self.open_internal("about:history"),
            Action::Downloads => self.open_internal("about:downloads"),
            Action::Bookmarks => self.open_internal("about:bookmarks"),
            Action::Passwords => self.open_internal(crate::passwords::page::PAGE),
            Action::ClearData => self.open_internal("about:history#limpar"),
            Action::MuteTab => {
                if !self.tabs.is_empty() {
                    let id = self.tabs.active().id;
                    self.toggle_mute(id);
                }
            }
            Action::NextWorkspace => self.cycle_workspace(1),
            Action::PrevWorkspace => self.cycle_workspace(-1),
            Action::Fullscreen => self.toggle_fullscreen(),
            Action::Print => self.open_print(),
            Action::Devtools => self.toggle_devtools(),
            Action::Reader => self.toggle_reader(),
            Action::Screenshot => self.toggle_shot(),
            Action::NewWindow => self
                .shared
                .ask(super::windows::Request::NewWindow(Vec::new())),
            Action::NewPrivateWindow => self
                .shared
                .ask(super::windows::Request::Private(Vec::new())),
            Action::CloseWindow => self.request_close_window(),
            Action::MainMenu => self.open_main_menu(None),
            Action::SearchTabs => self.toggle_tab_search(),
            Action::ViewSource => self.open_view_source(),
        }
    }

    /// O que foi digitado na barra de endereço, com o buscador escolhido.
    pub(super) fn resolve_typed(&self, text: &str) -> String {
        // `view-source:exemplo.com` completa o esquema por dentro.
        let t = text.trim();
        let n = crate::view_source::SCHEME.len();
        if t.get(..n)
            .is_some_and(|h| h.eq_ignore_ascii_case(crate::view_source::SCHEME))
        {
            let url = format!(
                "{}{}",
                crate::view_source::SCHEME,
                self.resolve_typed(&t[n..])
            );
            if crate::view_source::target(&url).is_some() {
                return url;
            }
        }
        let url = rush_core::resolve_input_with(text, |q| self.cfg.s.search_url(q));
        crate::omnibox::ascii_host(&url).unwrap_or(url)
    }

    pub(super) fn go_home(&mut self) {
        let home = self.cfg.s.startup.home_page.clone();
        if self.tabs.is_empty() {
            self.new_tab(&home, home == super::HOME);
        } else {
            self.navigate(home);
        }
    }

    /// Abre (ou volta para) a aba de configurações.
    pub(super) fn open_settings(&mut self) {
        if self.goes_to_normal(privileged::SETTINGS) {
            return;
        }
        let open = self
            .tabs
            .iter()
            .position(|t| t.url().split('#').next() == Some(privileged::SETTINGS));
        if let Some(i) = open {
            self.tabs.activate(i);
            self.after_switch();
        } else {
            self.new_tab(privileged::SETTINGS, false);
            self.blur_url();
        }
    }

    // ----------------------------------------------- pop-ups e ativação

    fn active_host_id(&self) -> Option<u64> {
        (!self.tabs.is_empty())
            .then(|| self.tabs.active())
            .and_then(|t| t.content.as_ref())
            .and_then(|c| c.host.as_ref())
            .map(|h| h.id)
    }

    /// Clique ou tecla na página ativa (ativação do usuário).
    pub(super) fn note_activation(&self) {
        if let Some(id) = self.active_host_id() {
            crate::policy::note_activation(id);
        }
    }

    /// A aba `id` pode abrir outra agora (pop-up)?
    pub(super) fn popup_allowed(&self, id: TabId) -> bool {
        if !self.cfg.s.content.block_popups {
            return true;
        }
        self.tabs
            .iter()
            .find(|t| t.id == id)
            .and_then(|t| t.content.as_ref())
            .and_then(|c| c.host.as_ref())
            .is_some_and(|h| crate::policy::activated(h.id, Some(crate::policy::TRANSIENT)))
    }

    // ----------------------------------------- parâmetros de rastreamento

    /// Endereço a abrir na aba `id` sem `utm_*`, `fbclid`, `gclid`... se a
    /// pessoa pediu. Dentro do mesmo site eles são do próprio site e ficam.
    pub(super) fn clean_url(&self, id: TabId, url: String) -> String {
        if !self.cfg.s.privacy.strips_tracking() {
            return url;
        }
        let Some(clean) = rush_net::tracking::strip(&url) else {
            return url;
        };
        let here = self.tabs.get(id).map(|t| t.url()).unwrap_or_default();
        let site = |u: &str| rush_net::registrable_domain(&super::panels::bare_host(u));
        if here.starts_with("http") && site(here) == site(&url) {
            return url;
        }
        clean
    }

    // ------------------------------------------------------ modo só HTTPS

    /// Endereço a buscar de fato (com o modo só HTTPS, `http` vira `https`).
    pub(super) fn upgrade_url(&self, url: String) -> String {
        if self.cfg.s.privacy.https_only {
            if let Some(u) = crate::policy::upgrade(&url) {
                return u;
            }
        }
        url
    }

    /// A busca de `url` falhou: se era uma subida para HTTPS, a página de
    /// aviso entra no lugar.
    pub(super) fn https_fallback(&self, url: &str) -> Option<String> {
        if !self.cfg.s.privacy.https_only {
            return None;
        }
        let http = format!("http://{}", url.strip_prefix("https://")?);
        crate::policy::upgrade(&http).filter(|u| u == url)?;
        Some(crate::policy::https_warning_url(&http))
    }

    // ------------------------------------------------------------- sessão

    pub(super) fn session_snapshot(&self) -> Session {
        let mut tabs = Vec::new();
        let mut active = 0;
        for (i, t) in self.tabs.iter().enumerate() {
            if t.history.is_empty() {
                continue;
            }
            if i == self.tabs.active_index() {
                active = tabs.len();
            }
            tabs.push(saved_tab(t));
        }
        let mut workspaces = self.x.ws.clone();
        workspaces.active = self.tabs.group();
        Session {
            tabs,
            active,
            workspaces,
            bounds: self.bounds,
        }
    }

    /// Abre as abas do início na primeira janela: assistente na primeira
    /// vez, endereços da linha de comando, ou o que as configurações pedem.
    /// `saved` é a sessão anterior (as abas fixadas e os espaços voltam
    /// sempre; reabrir tudo é com `windows.rs`).
    pub(super) fn open_startup_tabs(&mut self, urls: &[String], saved: Option<&session::State>) {
        if urls.is_empty() && settings::store().first_run() {
            self.new_tab(privileged::WELCOME, false);
            return;
        }
        let s = self.cfg.s.clone();
        if let Some(saved) = saved {
            self.restore_pinned(saved);
        }
        if !urls.is_empty() {
            for u in urls {
                self.new_tab(u, false);
            }
            return;
        }
        match s.startup.mode {
            StartupMode::Urls if !s.startup.urls.is_empty() => {
                for u in &s.startup.urls {
                    self.new_tab(u, false);
                }
                self.tabs.activate(self.tabs.pinned_count());
                self.after_switch();
            }
            _ => {
                let home = s.startup.home_page.clone();
                self.new_tab(&home, home == super::HOME);
            }
        }
    }

    /// Uma aba guardada, com o histórico e a rolagem dela, ainda dormindo.
    pub(super) fn restore_tab(&mut self, t: &SavedTab) -> rush_core::TabId {
        let id = self.tabs.open();
        let clock = self.shared.tick();
        let zoom = self.zoom_of(t.url().unwrap_or(""));
        if let Some(tab) = self.tabs.get_mut(id) {
            tab.history = rush_core::History::from_entries(t.history.clone(), t.index)
                .with_scrolls(&t.scrolls);
            tab.muted = t.muted;
            tab.title = if t.title.is_empty() {
                rush_core::display_host(t.url().unwrap_or("")).to_string()
            } else {
                t.title.clone()
            };
            let mut c = TabContent::fresh(clock, zoom);
            c.discarded = true;
            tab.content = Some(c);
        }
        id
    }

    /// Põe nesta janela (vazia) as abas de uma janela salva: só a ativa
    /// carrega já; as outras ficam "dormindo" e carregam quando escolhidas.
    pub(super) fn restore_window(&mut self, saved: &Session) {
        for t in &saved.tabs {
            let id = self.restore_tab(t);
            if let Some(tab) = self.tabs.get_mut(id) {
                tab.pinned = t.pinned;
                tab.group = t.group;
            }
        }
        // Espaços de trabalho: só as abas do espaço salvo (e as fixadas)
        // aparecem.
        self.x.ws = saved.workspaces.clone();
        self.tabs.switch_group(self.x.ws.active);
        let want = saved.active.min(self.tabs.len().saturating_sub(1));
        if self.tabs.at(want).is_some_and(|t| self.tabs.is_visible(t)) {
            self.tabs.activate(want);
        }
        if self.tabs.visible_indices().is_empty() {
            let home = self.cfg.s.startup.home_page.clone();
            self.new_tab(&home, home == super::HOME);
            return;
        }
        self.sync_all_tab_audio();
        self.after_switch();
    }

    /// Fora do "continuar de onde parei": só as abas fixadas e os espaços
    /// voltam (como nos outros navegadores).
    fn restore_pinned(&mut self, saved: &session::State) {
        let Some(front) = saved.windows.get(saved.focused) else {
            return;
        };
        self.x.ws = front.workspaces.clone();
        let pinned = saved.windows.iter().flat_map(|w| &w.tabs);
        for t in pinned.filter(|t| t.pinned) {
            let id = self.restore_tab(t);
            if let Some(tab) = self.tabs.get_mut(id) {
                tab.pinned = true;
            }
        }
        self.tabs.switch_group(self.x.ws.active);
        self.sync_all_tab_audio();
    }
}

/// A aba como ela volta depois (sessão, `Ctrl+Shift+T`).
pub(super) fn saved_tab(t: &rush_core::Tab<TabContent>) -> SavedTab {
    let (entries, index) = t.history.entries();
    // Dormindo, a rolagem que vale é a do histórico.
    let loaded = t.content.as_ref().is_some_and(|c| c.host.is_some());
    let shown = (loaded && !t.history.shown_url().is_empty()).then_some(t.scroll_y);
    let mut saved = SavedTab::new(&t.title, entries, &t.history.scrolls(shown), index);
    saved.pinned = t.pinned;
    saved.muted = t.muted;
    saved.group = t.group;
    saved
}

/// O que os renderers aplicam de uma versão das configurações.
fn renderer_prefs_of(s: &Settings) -> RendererPrefs {
    let c = &s.content;
    RendererPrefs {
        js: c.javascript && crate::js::env_choice().unwrap_or(true),
        reduced_motion: s.still(),
        dark: s.sites_dark(),
        frame_rate: s.performance.frame_rate,
        font_serif: c.font_serif.clone(),
        font_sans: c.font_sans.clone(),
        font_mono: c.font_mono.clone(),
        min_font_size: c.min_font_size as f32,
        spellcheck: s.spell.on,
        contrast: theme::contrast_colors(),
    }
}
