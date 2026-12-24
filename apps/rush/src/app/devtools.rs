//! Painel das ferramentas de desenvolvedor (F12 / Ctrl+Shift+I).
//!
//! O painel é a página privilegiada `about:devtools` num renderer próprio
//! (outro processo), encaixado no cartão da página à direita ou embaixo,
//! com a divisória arrastável. Ele fala com o navegador pelo canal das
//! páginas internas (`rushSettings.devtools(método, parâmetros)`); o
//! navegador responde o que é dele (rede, cookies, armazenamento) e repassa
//! o resto ao agente do renderer inspecionado (`ToRenderer::Devtools`).
//! As respostas e eventos do agente (`ToBrowser::Devtools`) só seguem para
//! o painel aberto na mesma aba; sem painel, são descartadas.
//!
//! Nenhuma página da web fala este protocolo: o canal das páginas internas
//! só existe em processos travados nelas, e a única entrada para o agente
//! é o navegador.

use rush_core::TabId;
use rush_gfx::{Color, Rect};
use rush_ipc::{Button, InputEvent, Mods, ToRenderer, Viewport};
use rush_paint::Canvas;
use winit::event::{KeyEvent, MouseButton};
use winit::keyboard::Key;
use winit::window::CursorIcon;

use super::device::{Device, Edge};
use super::panels::bare_host;
use super::{card_px, key_name, App};
use crate::cursors::Pointer;
use crate::host::{Host, HostEvent};
use crate::json::Json;
use crate::privileged::{self, Request};
use crate::settings;
use crate::ui::Geom;

/// Endereço da página do painel.
pub const URL: &str = privileged::DEVTOOLS;
/// Folga entre a página e o painel (também a área da divisória).
const GAP: f32 = 6.0;
/// Menor tamanho do painel e da página ao arrastar a divisória.
const MIN_PANE: f32 = 220.0;
const MIN_PAGE: f32 = 180.0;

/// Painel aberto numa aba.
pub(super) struct Pane {
    pub host: Option<Host>,
    shown: bool,
    px: Vec<u32>,
    size: (u32, u32),
    valid: bool,
    /// Processo inspecionado ao qual o agente foi ligado.
    attached_to: u64,
    /// O teclado vai para o painel (o último clique foi nele).
    pub focus: bool,
    mouse_in: bool,
    mouse_down: bool,
    cursor: Pointer,
    /// Arrastando a divisória: posição inicial do mouse e tamanho.
    drag: Option<(f32, f32)>,
    /// Tamanho em uso durante o arraste (px lógicos).
    live_size: Option<f32>,
    crashed: Option<String>,
    /// "Preservar log" e o que sobrou dos processos anteriores.
    preserve: bool,
    archive: Vec<Json>,
    no_cache: bool,
    /// Tela imitada (modo responsivo), a borda dela em arraste e o que o
    /// painel já sabe.
    pub device: Option<Device>,
    pub device_drag: Option<Edge>,
    pub device_told: String,
    /// Último `Debugger.configure` do painel: vai antes da página num
    /// processo novo, senão os primeiros scripts rodariam sem parar.
    debug: Option<Json>,
    /// A página está parada no depurador.
    paused: bool,
}

/// Processo novo da aba: já nasce com a tela imitada pelo painel.
pub(super) fn greet(h: &Host, p: Option<&Pane>) {
    if let Some(d) = p.and_then(|p| p.device.as_ref()) {
        h.send(&Device::message(Some(d)));
    }
    if let Some(c) = p.and_then(|p| p.debug.as_ref()) {
        h.send(&agent_cmd("Debugger.configure", c.clone()));
    }
}

impl Pane {
    /// A aba vai para outra janela: solta a superfície do painel (lá ele
    /// ganha uma do tamanho certo).
    pub(super) fn conceal(&mut self) {
        if let Some(h) = self.host.as_mut().filter(|_| self.shown) {
            h.hide();
        }
        self.shown = false;
        self.valid = false;
        self.drag = None;
    }
}

/// Quem atende um método do protocolo.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Route {
    /// O navegador (rede, cookies, armazenamento, o próprio painel).
    Browser,
    /// O agente no renderer inspecionado.
    Agent,
}

/// Roteamento pelo prefixo do método.
pub(super) fn route(method: &str) -> Route {
    match method.split('.').next().unwrap_or("") {
        "Network" | "Pane" | "Device" => Route::Browser,
        // O armazenamento da página é lido e escrito na própria página (ela
        // tem a cópia viva e avisa as outras abas da origem).
        "Storage" if !matches!(method, "Storage.local" | "Storage.session" | "Storage.edit") => {
            Route::Browser
        }
        _ => Route::Agent,
    }
}

/// Mensagem do agente para o painel: o JSON é refeito aqui (o renderer da
/// página é tratado como hostil e não escolhe os campos do envelope).
pub(super) fn envelope(agent_msg: &str) -> Option<String> {
    let msg = Json::parse(agent_msg).ok()?;
    if !matches!(msg, Json::Obj(_)) {
        return None;
    }
    Some(
        Json::obj()
            .with("type", "devtools")
            .with("msg", msg)
            .to_compact(),
    )
}

fn reply(id: f64, r: Result<Json, String>) -> String {
    let mut m = Json::obj();
    m.put("id", id);
    match r {
        Ok(v) => m.put("result", v),
        Err(e) => m.put("error", e),
    }
    Json::obj()
        .with("type", "devtools")
        .with("msg", m)
        .to_compact()
}

fn agent_cmd(method: &str, params: Json) -> ToRenderer {
    ToRenderer::Devtools(
        Json::obj()
            .with("id", 0u64)
            .with("method", method)
            .with("params", params)
            .to_compact(),
    )
}

impl App {
    pub(super) fn pane(&self, id: TabId) -> Option<&Pane> {
        self.tabs.get(id)?.content.as_ref()?.devtools.as_deref()
    }

    pub(super) fn pane_mut(&mut self, id: TabId) -> Option<&mut Pane> {
        self.tabs
            .get_mut(id)?
            .content
            .as_mut()?
            .devtools
            .as_deref_mut()
    }

    pub(super) fn active_pane(&self) -> Option<&Pane> {
        (!self.tabs.is_empty())
            .then(|| self.tabs.active().id)
            .and_then(|id| self.pane(id))
    }

    pub(super) fn active_pane_mut(&mut self) -> Option<&mut Pane> {
        let id = (!self.tabs.is_empty()).then(|| self.tabs.active().id)?;
        self.pane_mut(id)
    }

    /// F12: abre ou fecha o painel da aba ativa.
    pub(super) fn toggle_devtools(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let id = self.tabs.active().id;
        if self.pane(id).is_some() {
            self.close_devtools(id);
        } else {
            self.open_devtools(id);
        }
    }

    pub(super) fn open_devtools(&mut self, id: TabId) {
        self.open_devtools_at(id, URL);
    }

    /// Abre o painel em `url` (`about:devtools#console` abre no console).
    fn open_devtools_at(&mut self, id: TabId, url: &str) {
        if self.pane(id).is_some() || self.fullscreen.is_some() {
            return;
        }
        let host = match self.spawn_host() {
            Ok(mut h) => {
                let res = rush_engine::ResourceLoader::fetch(self.loader.as_ref(), url);
                h.commit(1, url, res);
                Some(h)
            }
            Err(e) => {
                eprintln!("rush: {e}");
                None
            }
        };
        let Some(c) = self.tabs.get_mut(id).and_then(|t| t.content.as_mut()) else {
            return;
        };
        c.devtools = Some(Box::new(Pane {
            host,
            shown: false,
            px: Vec::new(),
            size: (0, 0),
            valid: false,
            attached_to: 0,
            focus: true,
            mouse_in: false,
            mouse_down: false,
            cursor: Pointer::DEFAULT,
            drag: None,
            live_size: None,
            crashed: None,
            preserve: false,
            archive: Vec::new(),
            no_cache: false,
            device: None,
            device_drag: None,
            device_told: String::new(),
            debug: None,
            paused: false,
        }));
        self.page_valid = false;
        self.full = true;
        self.sync_visibility();
        self.redraw();
    }

    pub(super) fn close_devtools(&mut self, id: TabId) {
        let Some(c) = self.tabs.get_mut(id).and_then(|t| t.content.as_mut()) else {
            return;
        };
        if c.devtools.take().is_none() {
            return;
        }
        if let Some(h) = c.host.as_ref() {
            h.send(&agent_cmd("Agent.attach", Json::obj().with("on", false)));
            h.send(&Device::message(None));
            let log = h.netlog();
            log.detailed
                .store(false, std::sync::atomic::Ordering::Relaxed);
            log.no_cache
                .store(false, std::sync::atomic::Ordering::Relaxed);
            log.drop_bodies();
        }
        self.page_valid = false;
        self.full = true;
        self.sync_visibility();
        self.update_cursor();
        self.redraw();
    }

    /// Divide o cartão entre a página e o painel (se a aba ativa tem um).
    pub(super) fn devtools_split(&self, g: &mut Geom) {
        let Some(p) = self.active_pane() else { return };
        if self.fullscreen.is_some() {
            return;
        }
        let full = g.card;
        let cfg = &self.cfg.s.devtools;
        let size = p.live_size.unwrap_or(cfg.size as f32);
        if cfg.dock == "bottom" {
            let max = (full.h - MIN_PAGE - GAP).max(MIN_PANE.min(full.h * 0.5));
            let h = size.clamp(MIN_PANE.min(max), max).round();
            g.card = Rect::new(full.x, full.y, full.w, (full.h - h - GAP).max(1.0));
            g.devtools = Some(Rect::new(full.x, full.bottom() - h, full.w, h));
        } else {
            let max = (full.w - MIN_PAGE - GAP).max(MIN_PANE.min(full.w * 0.5));
            let w = size.clamp(MIN_PANE.min(max), max).round();
            g.card = Rect::new(full.x, full.y, (full.w - w - GAP).max(1.0), full.h);
            g.devtools = Some(Rect::new(full.right() - w, full.y, w, full.h));
        }
    }

    /// Área da divisória (entre a página e o painel), px lógicos.
    fn devtools_splitter(g: &Geom) -> Option<Rect> {
        let d = g.devtools?;
        Some(if d.x > g.stage.right() - 1.0 {
            Rect::new(g.stage.right(), d.y, d.x - g.stage.right(), d.h)
        } else {
            Rect::new(d.x, g.stage.bottom(), d.w, d.y - g.stage.bottom())
        })
    }

    /// Mostra, redimensiona ou esconde os painéis (junto com as páginas) e
    /// religa o agente quando o processo da aba muda.
    /// O processo é do painel de alguma aba desta janela?
    pub(super) fn devtools_owns(&self, hid: u64) -> bool {
        self.tabs.iter().any(|t| {
            t.content
                .as_ref()
                .and_then(|c| c.devtools.as_ref())
                .and_then(|p| p.host.as_ref())
                .is_some_and(|h| h.id == hid)
        })
    }

    pub(super) fn devtools_sync(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let g = self.geom();
        let s = self.scale;
        let active = self.tabs.active_index();
        let hidden = self.hidden;
        let mut changed = false;
        let mut attach = Vec::new();
        for (i, t) in self.tabs.iter_mut().enumerate() {
            let Some(c) = t.content.as_mut() else {
                continue;
            };
            let tab_host = c.host.as_ref().map(|h| h.id);
            let Some(p) = c.devtools.as_deref_mut() else {
                continue;
            };
            if let Some(hid) = tab_host {
                if hid != p.attached_to {
                    p.attached_to = hid;
                    p.paused = false;
                    attach.push(t.id);
                }
            }
            let Some(h) = p.host.as_mut() else { continue };
            let want = i == active && !hidden && g.devtools.is_some();
            if !want {
                if p.shown {
                    h.hide();
                    p.shown = false;
                }
                continue;
            }
            let dev = g.devtools.unwrap_or_default();
            let phys = card_px(dev, s);
            let size = (phys.w.max(1.0) as u32, phys.h.max(1.0) as u32);
            if size != p.size {
                p.px = vec![0xffff_ffff; size.0 as usize * size.1 as usize];
                p.size = size;
                p.valid = false;
                changed = true;
            }
            let view = Viewport {
                width: dev.w.max(1.0),
                height: dev.h.max(1.0),
                scale: s,
            };
            if p.shown {
                h.resize(view, size);
            } else {
                h.show(view, size);
                p.shown = true;
            }
        }
        for id in attach {
            self.devtools_attach(id);
        }
        self.device_report();
        if changed {
            self.full = true;
        }
    }

    /// Liga o agente do renderer da aba ao painel (e o registro de rede).
    fn devtools_attach(&mut self, id: TabId) {
        let Some(c) = self.tabs.get(id).and_then(|t| t.content.as_ref()) else {
            return;
        };
        let no_cache = c.devtools.as_ref().is_some_and(|p| p.no_cache);
        if let Some(h) = c.host.as_ref() {
            h.send(&agent_cmd("Agent.attach", Json::obj().with("on", true)));
            let log = h.netlog();
            log.detailed
                .store(true, std::sync::atomic::Ordering::Relaxed);
            log.no_cache
                .store(no_cache, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Antes de trocar o processo da aba: com "preservar log", guarda os
    /// pedidos do processo que vai embora.
    pub(super) fn devtools_before_swap(&mut self, id: TabId) {
        let Some(c) = self.tabs.get_mut(id).and_then(|t| t.content.as_mut()) else {
            return;
        };
        let Some(h) = c.host.as_ref() else { return };
        let Some(p) = c.devtools.as_deref_mut() else {
            return;
        };
        if p.preserve {
            if let Json::Arr(list) = h.netlog().list() {
                for mut e in list {
                    e.put("old", true);
                    p.archive.push(e);
                }
                let n = p.archive.len();
                if n > 1000 {
                    p.archive.drain(..n - 1000);
                }
            }
        }
    }

    /// O documento principal chegou ao processo da aba: entra no registro
    /// de rede (sem "preservar log", o registro recomeça).
    pub(super) fn devtools_document(
        &mut self,
        id: TabId,
        url: &str,
        doc: Option<(u16, String, usize)>,
        error: Option<&str>,
        ms: f64,
    ) {
        let Some(c) = self.tabs.get(id).and_then(|t| t.content.as_ref()) else {
            return;
        };
        let Some(h) = c.host.as_ref() else { return };
        let preserve = c.devtools.as_ref().is_some_and(|p| p.preserve);
        if !preserve {
            h.netlog().clear();
        }
        let (status, mime, size) = doc.unwrap_or((0, String::new(), 0));
        h.netlog().document(url, status, &mime, size, ms, error);
        // Depuração e capturas: `RUSH_DEVTOOLS=<aba>` abre o painel na
        // primeira página (`con`, `net`, `app`, `perf`; `el@x,y` escolhe o
        // elemento no ponto).
        static AUTO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if let Ok(v) = std::env::var("RUSH_DEVTOOLS") {
            if !url.starts_with("about:") && !AUTO.swap(true, std::sync::atomic::Ordering::Relaxed)
            {
                let v: String = v.chars().filter(|c| !c.is_control()).take(2000).collect();
                self.open_devtools_at(id, &format!("{URL}#{v}"));
            }
        }
    }

    /// Eventos de um processo de painel (`None` quando consumido).
    pub(super) fn devtools_on_host(&mut self, hid: u64, ev: HostEvent) -> Option<HostEvent> {
        let Some(tab) = self.tabs.iter().find_map(|t| {
            let p = t.content.as_ref()?.devtools.as_ref()?;
            p.host.as_ref().is_some_and(|h| h.id == hid).then_some(t.id)
        }) else {
            return Some(ev);
        };
        let active = !self.tabs.is_empty() && self.tabs.active().id == tab;
        match ev {
            HostEvent::Gone(reason) => {
                if let Some(p) = self.pane_mut(tab) {
                    p.host = None;
                    p.shown = false;
                    p.crashed = Some(reason);
                }
                self.full = true;
                self.redraw();
            }
            HostEvent::Msg(m) => self.devtools_message(tab, active, m),
            HostEvent::Audio
            | HostEvent::VideoFrame { .. }
            | HostEvent::Hung(_)
            | HostEvent::Login(_)
            | HostEvent::Form { .. }
            | HostEvent::Fill { .. }
            | HostEvent::Frame(..)
            | HostEvent::FrameDoc(_) => {}
        }
        None
    }

    fn devtools_message(&mut self, tab: TabId, active: bool, m: rush_ipc::ToBrowser) {
        use rush_ipc::ToBrowser as B;
        match m {
            B::Frame(f) => {
                let Some(p) = self.pane_mut(tab) else { return };
                let (w, h) = p.size;
                let Some(host) = p.host.as_ref() else { return };
                if !active || !p.shown || !host.take_frame(&f, &mut p.px, w, h) {
                    return;
                }
                p.valid = true;
                self.full = true;
                self.request_frame();
            }
            B::Cursor(c) => {
                if let Some(p) = self.pane_mut(tab) {
                    p.cursor = Pointer::from_css(&c);
                }
                self.devtools_cursor();
            }
            B::Copy(text) => rush_sys::clipboard_set(&text),
            B::Privileged(text) => self.devtools_request(tab, &text),
            B::Dialog(a) => {
                if let Some(h) = self.pane_mut(tab).and_then(|p| p.host.as_ref()) {
                    h.answer_dialog(a.id, None);
                }
            }
            // O painel não navega, não abre abas nem toca som.
            _ => {}
        }
    }

    /// Resposta ou evento do agente da aba: segue para o painel, se aberto.
    pub(super) fn devtools_from_agent(&mut self, tab: TabId, text: &str) {
        let Some(p) = self.pane(tab) else { return };
        let Some(h) = p.host.as_ref() else { return };
        if let Some(env) = envelope(text) {
            h.send(&ToRenderer::Privileged(env));
        }
        let paused = if text.starts_with("{\"event\":\"Debugger.paused\"") {
            true
        } else if text.starts_with("{\"event\":\"Debugger.resumed\"") {
            false
        } else {
            return;
        };
        if let Some(p) = self.pane_mut(tab) {
            p.paused = paused;
            // F8, F10 e F11 já valem sem um clique no painel.
            p.focus |= paused;
            self.full = true;
            self.redraw();
        }
    }

    /// Véu e aviso sobre a página parada no depurador.
    pub(super) fn devtools_paint_paused(&self, p: &mut crate::ui::Painter, card: Rect) {
        if !self.active_pane().is_some_and(|p| p.paused) {
            return;
        }
        let th = self.cfg.theme;
        p.rect(card, rush_gfx::Color::rgba(0, 0, 0, 70));
        let f = rush_gfx::FontSpec::new(12.5);
        let msg = "Página parada no depurador. F8 continua, F10 avança";
        let w = p.measure(msg, f) + 28.0;
        let r = Rect::new(
            card.x + ((card.w - w) / 2.0).max(4.0),
            card.y + 14.0,
            w,
            30.0,
        );
        p.rrect(r.outset(1.0), 16.0, th.outline);
        p.rrect(r, 15.0, th.popup);
        p.text(r.x + 14.0, r.y + 19.5, msg, f, th.text);
    }

    fn devtools_send(&self, tab: TabId, msg: String) {
        if let Some(h) = self.pane(tab).and_then(|p| p.host.as_ref()) {
            h.send(&ToRenderer::Privileged(msg));
        }
    }

    /// Manda o estado (tema, configurações) a todos os painéis abertos.
    pub(super) fn devtools_push_state(&self, msg: &str) {
        for t in self.tabs.iter() {
            if let Some(h) = t
                .content
                .as_ref()
                .and_then(|c| c.devtools.as_ref())
                .and_then(|p| p.host.as_ref())
            {
                h.send(&ToRenderer::Privileged(msg.to_string()));
            }
        }
    }

    /// Pedido da página do painel.
    fn devtools_request(&mut self, tab: TabId, text: &str) {
        let Some(req) = Request::parse(text) else {
            return;
        };
        match req.op.as_str() {
            "hello" => {
                let st = self.state_for(&self.cfg.s);
                self.devtools_send(tab, st);
            }
            "devtools" => {
                let method = req.str("method").unwrap_or("").to_string();
                let params = req.body.get("params").cloned().unwrap_or_else(Json::obj);
                let id = req.id;
                if method == "Debugger.configure" {
                    if let Some(p) = self.pane_mut(tab) {
                        p.debug = Some(params.clone());
                    }
                }
                if route(&method) == Route::Browser {
                    let r = self.devtools_browser_call(tab, &method, &params);
                    self.devtools_send(tab, reply(id, r));
                    return;
                }
                let cmd = Json::obj()
                    .with("id", id)
                    .with("method", method.as_str())
                    .with("params", params)
                    .to_compact();
                let sent = self
                    .tabs
                    .get(tab)
                    .and_then(|t| t.content.as_ref())
                    .and_then(|c| c.host.as_ref())
                    .is_some_and(|h| h.send(&ToRenderer::Devtools(cmd)));
                if !sent {
                    self.devtools_send(tab, reply(id, Err("a página não está carregada".into())));
                }
            }
            _ => {
                let r = privileged::reply(req.id, Err("operação desconhecida no painel".into()));
                self.devtools_send(tab, r);
            }
        }
    }

    /// Métodos que o navegador atende (dados fora do renderer da página).
    fn devtools_browser_call(
        &mut self,
        tab: TabId,
        method: &str,
        params: &Json,
    ) -> Result<Json, String> {
        use std::sync::atomic::Ordering::Relaxed;
        let t = self.tabs.get(tab).ok_or("aba fechada")?;
        let url = t.url().to_string();
        let title = t.title.clone();
        let origin = rush_engine::origin_of(&url).unwrap_or_default();
        let host = t.content.as_ref().and_then(|c| c.host.as_ref());
        match method {
            "Pane.info" => Ok(Json::obj()
                .with("url", url.as_str())
                .with("title", title.as_str())
                .with("dock", self.cfg.s.devtools.dock.as_str())),
            "Device.set" | "Device.get" => self.device_call(tab, method, params),
            "Pane.close" => {
                self.close_devtools(tab);
                Ok(Json::Bool(true))
            }
            "Pane.reload" => {
                self.reload_tab(tab);
                Ok(Json::Bool(true))
            }
            "Pane.copy" => {
                rush_sys::clipboard_set(params.get_str("text").unwrap_or(""));
                Ok(Json::Bool(true))
            }
            "Pane.dock" => {
                let dock = params.get_str("dock").unwrap_or("right");
                let dock = if dock == "bottom" { "bottom" } else { "right" };
                let s = settings::store().set("devtools.dock", Json::str(dock))?;
                self.apply_settings(s);
                Ok(Json::str(dock))
            }
            "Network.list" => {
                let p = self.pane(tab).ok_or("painel fechado")?;
                let mut list = p.archive.clone();
                if let Some(Json::Arr(now)) = host.map(|h| h.netlog().list()) {
                    list.extend(now);
                }
                Ok(Json::obj()
                    .with("entries", Json::Arr(list))
                    .with("preserve", p.preserve)
                    .with("cacheDisabled", p.no_cache))
            }
            "Network.detail" => {
                let id = params.u64("id").unwrap_or(0);
                host.and_then(|h| h.netlog().detail(id))
                    .ok_or_else(|| "pedido não está mais no registro".into())
            }
            "Network.clear" => {
                if let Some(h) = host {
                    h.netlog().clear();
                }
                if let Some(p) = self.pane_mut(tab) {
                    p.archive.clear();
                }
                Ok(Json::Bool(true))
            }
            "Network.setPreserve" => {
                let on = params.bool("on").unwrap_or(false);
                let p = self.pane_mut(tab).ok_or("painel fechado")?;
                p.preserve = on;
                if !on {
                    p.archive.clear();
                }
                Ok(Json::Bool(on))
            }
            "Network.setCacheDisabled" => {
                let on = params.bool("on").unwrap_or(false);
                if let Some(h) = host {
                    h.netlog().no_cache.store(on, Relaxed);
                }
                self.pane_mut(tab).ok_or("painel fechado")?.no_cache = on;
                Ok(Json::Bool(on))
            }
            "Storage.cookies" => {
                let h = bare_host(&url);
                let list = if h.is_empty() || origin.is_empty() {
                    Vec::new()
                } else {
                    self.loader.net.cookies_for_site(&h)
                };
                Ok(Json::Arr(
                    list.into_iter()
                        .map(|c| {
                            Json::obj()
                                .with("name", c.name)
                                .with("value", c.value)
                                .with("domain", c.domain)
                                .with("path", c.path)
                                .with("expires", c.expires.map_or(Json::Null, Json::from))
                                .with("secure", c.secure)
                                .with("httpOnly", c.http_only)
                                .with("hostOnly", c.host_only)
                                .with("sameSite", c.same_site)
                        })
                        .collect(),
                ))
            }
            "Storage.setCookie" => {
                let text = |k: &str| params.get_str(k).unwrap_or("").to_string();
                let c = rush_net::CookieInfo {
                    name: text("name"),
                    value: text("value"),
                    domain: text("domain"),
                    path: Some(text("path"))
                        .filter(|p| p.starts_with('/'))
                        .unwrap_or_else(|| "/".into()),
                    expires: params.num("expires").map(|n| n as i64),
                    secure: params.bool("secure").unwrap_or(false),
                    http_only: params.bool("httpOnly").unwrap_or(false),
                    host_only: params.bool("hostOnly").unwrap_or(true),
                    same_site: match params.get_str("sameSite").unwrap_or("") {
                        "Strict" => "Strict",
                        "Lax" => "Lax",
                        "None" => "None",
                        _ => "",
                    },
                };
                let old = params.get("old").and_then(|o| {
                    Some((o.get_str("name")?, o.get_str("domain")?, o.get_str("path")?))
                });
                // Um cookie de outro subdomínio do site é editado como se
                // viesse dele.
                let bare = bare_host(&url);
                let host = if c.host_only && !c.domain.is_empty() {
                    c.domain.as_str()
                } else {
                    bare.as_str()
                };
                let ours = self
                    .loader
                    .net
                    .cookies_for_site(&bare)
                    .iter()
                    .any(|k| k.domain == host);
                let from = match url.split_once("://") {
                    Some((scheme, _)) if ours && host != bare => {
                        format!("{scheme}://{host}/")
                    }
                    _ => url.clone(),
                };
                self.loader.net.edit_cookie(&from, old, &c)?;
                Ok(Json::Bool(true))
            }
            "Storage.deleteCookie" => {
                let host = bare_host(&url);
                let (name, domain, path) = (
                    params.get_str("name").unwrap_or(""),
                    params.get_str("domain").unwrap_or(""),
                    params.get_str("path").unwrap_or("/"),
                );
                // Só cookies do site da aba.
                let ours = self
                    .loader
                    .net
                    .cookies_for_site(&host)
                    .iter()
                    .any(|k| k.name == name && k.domain == domain && k.path == path);
                Ok(Json::Bool(
                    ours && self.loader.net.delete_cookie(name, domain, path),
                ))
            }
            "Storage.clearCookies" => {
                let host = bare_host(&url);
                if host.is_empty() || origin.is_empty() {
                    return Err("esta página não tem cookies".into());
                }
                let n = self.loader.net.clear_cookies_where(None, Some(&host));
                Ok(Json::Num(n as f64))
            }
            "Storage.inspect" => {
                if origin.is_empty() || origin == "null" {
                    return Ok(Json::obj().with("origin", origin.as_str()));
                }
                let snap = crate::platform::service().inspect(&origin);
                let mut j = Json::parse(&snap).unwrap_or_else(|_| Json::obj());
                j.put("origin", origin.as_str());
                j.put("serviceWorkers", crate::sw::registrations_json(&origin));
                Ok(j)
            }
            _ => Err(format!("método desconhecido: {method}")),
        }
    }

    // ------------------------------------------------------- desenho

    /// O painel no quadro da janela (moldura, conteúdo e cantos).
    pub(super) fn devtools_compose(&self, px: &mut [u32], g: &Geom, clip: Rect, full: bool) {
        let Some(dev) = g.devtools else { return };
        let Some(p) = self.active_pane() else { return };
        let (fw, fh) = self.frame_size;
        let s = self.scale;
        let phys = card_px(dev, s);
        let hit = phys.intersect(&clip);
        if !full && (hit.w <= 0.0 || hit.h <= 0.0) {
            return;
        }
        let th = self.cfg.theme;
        let radius = g.m.card_radius;
        {
            let mut c = Canvas::new(px, fw, fh);
            c.set_clip(clip);
            if full {
                c.fill_round_rect(
                    Rect::new(phys.x - s, phys.y - s, phys.w + 2.0 * s, phys.h + 2.0 * s),
                    (radius + 1.0) * s,
                    th.outline,
                );
            }
            c.fill_rect(phys.intersect(&clip), th.popup);
        }
        if p.valid && p.crashed.is_none() {
            crate::raster::blit(
                &p.px,
                p.size.0,
                clip.translate(-phys.x, -phys.y),
                px,
                fw,
                fh,
                phys.x as i32,
                phys.y as i32,
            );
        }
        let mut c = Canvas::new(px, fw, fh);
        c.set_clip(clip);
        if let Some(reason) = &p.crashed {
            let mut painter = crate::ui::Painter {
                c: &mut c,
                s,
                fonts: &self.fonts,
            };
            let f = rush_gfx::FontSpec::new(13.0);
            painter.text(
                dev.x + 16.0,
                dev.y + 28.0,
                "As ferramentas de desenvolvedor pararam. Pressione F12 duas vezes.",
                f,
                th.text,
            );
            let small = rush_gfx::FontSpec::new(11.0);
            painter.text(dev.x + 16.0, dev.y + 48.0, reason, small, th.dim);
        }
        // Cantos arredondados com a cor do fundo atrás deles.
        let backdrop = self.cfg.backdrop.borrow();
        let fallback = th.bottom;
        let x = phys.right() as i32 - 1;
        c.mask_round_corners(phys, radius * s, &|y| {
            backdrop.at(x, y, fw).unwrap_or(fallback)
        });
        // Divisória: um traço discreto no meio da folga.
        if full {
            if let Some(sp) = Self::devtools_splitter(g) {
                let r = Rect::new(sp.x * s, sp.y * s, sp.w * s, sp.h * s);
                let grip = if r.w < r.h {
                    Rect::new(
                        r.x + r.w / 2.0 - s,
                        r.y + r.h / 2.0 - 16.0 * s,
                        2.0 * s,
                        32.0 * s,
                    )
                } else {
                    Rect::new(
                        r.x + r.w / 2.0 - 16.0 * s,
                        r.y + r.h / 2.0 - s,
                        32.0 * s,
                        2.0 * s,
                    )
                };
                let col = if p.drag.is_some() {
                    th.accent
                } else {
                    Color::rgba(th.dim.r, th.dim.g, th.dim.b, 140)
                };
                c.fill_round_rect(grip, s, col);
            }
            let col = if p.device_drag.is_some() {
                th.accent
            } else {
                Color::rgba(th.dim.r, th.dim.g, th.dim.b, 140)
            };
            for r in self.device_grips(g) {
                c.fill_round_rect(Rect::new(r.x * s, r.y * s, r.w * s, r.h * s), s, col);
            }
        }
    }

    // ------------------------------------------------------- entrada

    pub(super) fn devtools_cursor(&self) {
        let Some(p) = self.active_pane() else { return };
        let g = self.geom();
        let (x, y) = self.mouse;
        if p.drag.is_some() || Self::devtools_splitter(&g).is_some_and(|r| r.contains(x, y)) {
            let vertical = g.devtools.is_some_and(|d| d.x > g.stage.right() - 1.0);
            self.show_cursor(Pointer::Icon(if vertical {
                CursorIcon::EwResize
            } else {
                CursorIcon::NsResize
            }));
        } else if let Some(c) = self.device_cursor() {
            self.show_cursor(Pointer::Icon(c));
        } else if p.mouse_in {
            self.show_cursor(p.cursor);
        }
    }

    fn devtools_input(&mut self, ev: InputEvent) {
        self.input_seq += 1;
        let seq = self.input_seq;
        if let Some(h) = self.active_pane().and_then(|p| p.host.as_ref()) {
            h.send(&ToRenderer::Input { seq, event: ev });
        }
    }

    /// Mouse andou: arraste da divisória ou movimento dentro do painel.
    pub(super) fn devtools_mouse_move(&mut self, x: f32, y: f32) -> bool {
        if self.active_pane().is_none() {
            return false;
        }
        let g = self.geom();
        let Some(dev) = g.devtools else { return false };
        if let Some((start, size0)) = self.active_pane().and_then(|p| p.drag) {
            let bottom = self.cfg.s.devtools.dock == "bottom";
            let delta = if bottom { start - y } else { start - x };
            if let Some(p) = self.active_pane_mut() {
                p.live_size = Some((size0 + delta).max(MIN_PANE));
            }
            self.page_valid = false;
            self.full = true;
            self.sync_visibility();
            self.redraw();
            return true;
        }
        if self.device_drag(x, y) {
            self.devtools_cursor();
            return true;
        }
        let inside = dev.contains(x, y);
        let was = self.active_pane().is_some_and(|p| p.mouse_in);
        let down = self.active_pane().is_some_and(|p| p.mouse_down);
        if let Some(p) = self.active_pane_mut() {
            p.mouse_in = inside;
        }
        if inside || down {
            if self.mouse_in_page {
                self.mouse_in_page = false;
                self.send_input(InputEvent::MouseLeave, false);
            }
            self.devtools_input(InputEvent::MouseMove {
                x: x - dev.x,
                y: y - dev.y,
            });
            self.devtools_cursor();
            return true;
        }
        if was {
            self.devtools_input(InputEvent::MouseLeave);
        }
        if Self::devtools_splitter(&g).is_some_and(|r| r.contains(x, y))
            || self.device_cursor().is_some()
        {
            self.devtools_cursor();
            return true;
        }
        false
    }

    /// Clique: começa o arraste da divisória ou vai ao painel. Fora dele, o
    /// teclado volta para a página.
    pub(super) fn devtools_click(&mut self, button: MouseButton) -> bool {
        if self.active_pane().is_none() {
            return false;
        }
        let (x, y) = self.mouse;
        let g = self.geom();
        let Some(dev) = g.devtools else { return false };
        if button == MouseButton::Left
            && Self::devtools_splitter(&g).is_some_and(|r| r.contains(x, y))
        {
            let bottom = self.cfg.s.devtools.dock == "bottom";
            let size = if bottom { dev.h } else { dev.w };
            if let Some(p) = self.active_pane_mut() {
                p.drag = Some((if bottom { y } else { x }, size));
            }
            self.full = true;
            self.redraw();
            return true;
        }
        if self.device_press(button) {
            return true;
        }
        if !dev.contains(x, y) {
            if let Some(p) = self.active_pane_mut() {
                p.focus = false;
            }
            return false;
        }
        let b = match button {
            MouseButton::Left => Button::Left,
            MouseButton::Right => Button::Right,
            MouseButton::Middle => Button::Middle,
            _ => return true,
        };
        self.url_focus = false;
        let mods = self.devtools_mods();
        if let Some(p) = self.active_pane_mut() {
            p.focus = true;
            p.mouse_down = true;
        }
        self.devtools_input(InputEvent::MouseDown {
            x: x - dev.x,
            y: y - dev.y,
            button: b,
            mods,
        });
        self.redraw();
        true
    }

    pub(super) fn devtools_release(&mut self, button: MouseButton) -> bool {
        if self.device_release() {
            self.full = true;
            self.redraw();
            return true;
        }
        let Some(p) = self.active_pane() else {
            return false;
        };
        if p.drag.is_some() && button == MouseButton::Left {
            let size = p.live_size;
            if let Some(p) = self.active_pane_mut() {
                p.drag = None;
            }
            if let Some(sz) = size {
                // A divisória fica onde o usuário largou (nas configurações).
                let _ = settings::store().set("devtools.size", Json::Num(sz.round() as f64));
                let s = settings::store().get();
                self.apply_settings(s);
                if let Some(p) = self.active_pane_mut() {
                    p.live_size = None;
                }
            }
            self.full = true;
            self.redraw();
            return true;
        }
        if !p.mouse_down {
            return false;
        }
        let b = match button {
            MouseButton::Left => Button::Left,
            MouseButton::Right => Button::Right,
            MouseButton::Middle => Button::Middle,
            _ => return true,
        };
        if let Some(p) = self.active_pane_mut() {
            p.mouse_down = false;
        }
        let g = self.geom();
        let dev = g.devtools.unwrap_or_default();
        let (x, y) = self.mouse;
        let mods = self.devtools_mods();
        self.devtools_input(InputEvent::MouseUp {
            x: x - dev.x,
            y: y - dev.y,
            button: b,
            mods,
        });
        true
    }

    pub(super) fn devtools_wheel(&mut self, dx: f32, dy: f32, smooth: bool) -> bool {
        let g = self.geom();
        let (x, y) = self.mouse;
        if !g.devtools.is_some_and(|d| d.contains(x, y)) {
            return false;
        }
        let mods = self.devtools_mods();
        self.devtools_input(InputEvent::Wheel(rush_ipc::Wheel {
            dx,
            dy,
            smooth,
            silent: false,
            mods,
        }));
        true
    }

    fn devtools_mods(&self) -> Mods {
        Mods {
            ctrl: self.mods.control_key(),
            shift: self.mods.shift_key(),
            alt: self.mods.alt_key(),
            meta: self.mods.super_key(),
        }
    }

    /// Teclas com o painel em foco (os atalhos do navegador já passaram).
    /// O teclado é do painel?
    /// O teclado foi para a interface da janela.
    pub(super) fn devtools_blur(&mut self) {
        if let Some(p) = self.active_pane_mut() {
            p.focus = false;
        }
    }

    pub(super) fn devtools_focused(&self) -> bool {
        self.active_pane().is_some_and(|p| p.focus)
    }

    pub(super) fn devtools_key(&mut self, ev: &KeyEvent) -> bool {
        if !self.devtools_focused() || self.url_focus {
            return false;
        }
        let pressed = ev.state == winit::event::ElementState::Pressed;
        let Some(key) = key_name(&ev.logical_key) else {
            return true;
        };
        let mods = self.devtools_mods();
        let code = format!("{:?}", ev.physical_key);
        if !pressed {
            self.devtools_input(InputEvent::KeyUp { key, code, mods });
            return true;
        }
        if mods.ctrl && matches!(&ev.logical_key, Key::Character(c) if c.eq_ignore_ascii_case("v"))
        {
            if let Some(clip) = rush_sys::clipboard_get() {
                self.devtools_input(InputEvent::Paste(clip));
                return true;
            }
        }
        let text = ev.text.as_deref().unwrap_or("").to_string();
        self.devtools_input(InputEvent::KeyDown {
            key,
            code,
            text,
            mods,
            repeat: ev.repeat,
        });
        true
    }

    /// Tecla de um roteiro de teste para o painel, se ele está em foco.
    pub(super) fn devtools_type(&mut self, ev: InputEvent) -> bool {
        let focus = self.active_pane().is_some_and(|p| p.focus) && !self.url_focus;
        if focus {
            self.devtools_input(ev);
        }
        focus
    }

    /// Com o painel em foco, alguns atalhos do navegador são dele (a busca
    /// na árvore em vez da busca na página). `true` se ficou com o painel.
    pub(super) fn devtools_action(&mut self, a: crate::shortcuts::Action) -> bool {
        let (key, ctrl, shift) = match a {
            crate::shortcuts::Action::Find => ("f", true, false),
            // Com o teclado no painel, é o modo de tela responsiva.
            crate::shortcuts::Action::MuteTab => ("M", true, true),
            // Parada, F11 entra na função em vez de encher a tela.
            crate::shortcuts::Action::Fullscreen
                if self.active_pane().is_some_and(|p| p.paused) =>
            {
                ("F11", false, false)
            }
            _ => return false,
        };
        self.devtools_type(InputEvent::KeyDown {
            key: key.into(),
            code: String::new(),
            text: String::new(),
            mods: Mods {
                ctrl,
                shift,
                ..Default::default()
            },
            repeat: false,
        })
    }

    /// "Inspecionar" do menu de contexto: abre o painel e escolhe o
    /// elemento sob o ponto (px CSS da página).
    pub(super) fn devtools_inspect_at(&mut self, x: f32, y: f32) {
        if self.tabs.is_empty() {
            return;
        }
        let id = self.tabs.active().id;
        self.open_devtools(id);
        self.devtools_sync();
        if let Some(h) = self.host_of_tab(id) {
            h.send(&agent_cmd(
                "Overlay.pickAt",
                Json::obj().with("x", x).with("y", y),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn methods_are_routed_by_owner() {
        assert_eq!(route("DOM.getDocument"), Route::Agent);
        assert_eq!(route("CSS.getMatched"), Route::Agent);
        assert_eq!(route("Runtime.evaluate"), Route::Agent);
        assert_eq!(route("Storage.session"), Route::Agent);
        assert_eq!(route("Storage.edit"), Route::Agent);
        assert_eq!(route("Storage.setCookie"), Route::Browser);
        assert_eq!(route("Device.set"), Route::Browser);
        assert_eq!(route("Network.list"), Route::Browser);
        assert_eq!(route("Storage.cookies"), Route::Browser);
        assert_eq!(route("Pane.close"), Route::Browser);
    }

    #[test]
    fn agent_messages_are_rewrapped() {
        let e = envelope(r#"{"id":3,"result":{"a":1}}"#).unwrap();
        assert_eq!(e, r#"{"type":"devtools","msg":{"id":3,"result":{"a":1}}}"#);
        // Um renderer hostil não injeta campos no envelope.
        assert!(envelope(r#"1,"type":"state""#).is_none());
        assert!(envelope(r#"{"id":1},"type":"state","settings":{}"#).is_none());
        assert!(envelope("[1,2]").is_none());
    }
}
