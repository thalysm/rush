//! Os `<iframe>` da aba na janela: leva as mensagens à árvore de quadros
//! (`crate::frames`), aplica o que ela decide e compõe os pixels.

use rush_ipc::frames::FrameOut;

use super::*;
use crate::frames::{Effect, Env, Fetched, Frames};

impl App {
    /// Roda `f` com os quadros da aba e o processo da página, e aplica os
    /// efeitos.
    fn with_frames(
        &mut self,
        id: TabId,
        active: bool,
        f: impl FnOnce(&mut Frames, &Env, &Host) -> Vec<Effect>,
    ) {
        let (iso, loader, js) = (self.iso, self.loader.clone(), self.js);
        let prefs = self.cfg.renderer_prefs();
        let spawn = move |sink: host::Sink, scripts: bool| {
            let h =
                Host::spawn(iso, loader.clone(), sink, js && scripts).map_err(|e| e.to_string())?;
            h.send(&ToRenderer::Prefs(prefs.clone()));
            Ok(h)
        };
        let Some(t) = self.tabs.get_mut(id) else {
            return;
        };
        let muted = t.muted;
        let Some(c) = t.content.as_mut() else { return };
        let Some(root) = c.host.as_ref() else { return };
        let env = Env {
            loader: &self.loader,
            sink: &self.sink,
            spawn: &spawn,
        };
        let before = c.frames.len();
        let effects = f(&mut c.frames, &env, root);
        if c.frames.len() > before {
            for h in c.frames.hosts() {
                h.audio().set_muted(muted);
            }
        }
        for e in effects {
            self.frame_effect(id, active, e);
        }
    }

    fn frame_effect(&mut self, id: TabId, active: bool, e: Effect) {
        match e {
            Effect::Damage(r) => {
                if active && self.page_valid {
                    self.page_damage = Some(self.page_damage.map_or(r, |d| d.union(&r)));
                    self.request_frame();
                }
            }
            Effect::NavigateTop {
                url,
                post,
                replace,
                from,
            } => {
                if !navigable(&url) {
                    return;
                }
                let post = post.map(|p| (p, from));
                if replace {
                    self.navigate_replacing(id, url, post);
                } else {
                    self.navigate_with(id, url, true, post);
                }
            }
            Effect::Routed(seq) => self.inputs.retain(|(s, _)| *s != seq),
            Effect::Entered => {
                if active {
                    self.fill_click_was_elsewhere();
                }
            }
            Effect::Tab(m) => self.on_message(id, active, m),
            Effect::Ask(hid, m) => self.on_frame_ask(id, active, hid, m),
            Effect::Audio => self.on_frame_audio(id),
            Effect::HostGone(hid) => self.shared.platform_ui.borrow_mut().host_gone(hid),
        }
    }

    pub(super) fn on_frames(&mut self, id: TabId, active: bool, m: FrameOut) {
        self.with_frames(id, active, |f, env, root| f.on_root(env, root, m));
    }

    pub(super) fn on_frame_event(&mut self, id: TabId, active: bool, hid: u64, ev: HostEvent) {
        if let HostEvent::VideoFrame { media, image } = &ev {
            self.shared.pip_frame(hid, *media, image);
        }
        self.with_frames(id, active, |f, env, root| f.on_frame(env, root, hid, ev));
    }

    pub(super) fn on_frame_doc(&mut self, id: TabId, active: bool, d: Fetched) {
        self.with_frames(id, active, |f, env, root| f.on_fetched(env, root, d));
    }

    pub(super) fn frames_root_url(&mut self, id: TabId, url: &str) {
        self.with_frames(id, false, |f, _, root| {
            f.root_url(root, url);
            Vec::new()
        });
    }

    /// Outro documento na aba (ou o processo dela acabou): os quadros do
    /// anterior acabam.
    pub(super) fn reset_frames(&mut self, id: TabId, url: &str, headers: &[(String, String)]) {
        let Some(c) = self.tabs.get_mut(id).and_then(|t| t.content.as_mut()) else {
            return;
        };
        let gone: Vec<u64> = c.frames.hosts().map(|h| h.id).collect();
        c.frames.reset(url, headers);
        let mut ui = self.shared.platform_ui.borrow_mut();
        for h in gone {
            ui.host_gone(h);
        }
    }

    /// O ícone de som da aba vale para a página e os quadros dela.
    pub(super) fn on_frame_audio(&mut self, id: TabId) {
        let on = self
            .tabs
            .get(id)
            .and_then(|t| t.content.as_ref())
            .is_some_and(|c| {
                c.frames.audible() || c.host.as_ref().is_some_and(|h| h.audio().audible())
            });
        self.on_tab_audio(id, on);
    }

    /// Pedido de um quadro que a janela responde (já conferido com o
    /// `allow` do elemento).
    fn on_frame_ask(&mut self, id: TabId, active: bool, hid: u64, m: ToBrowser) {
        if let ToBrowser::Picker(ask) = m {
            self.open_picker(id, hid, ask);
            return;
        }
        let m = match m {
            ToBrowser::Dialog(a) => return self.on_dialog(id, hid, a),
            ToBrowser::Open { url, .. } => {
                self.on_outside(id, hid, &url);
                return;
            }
            ToBrowser::Menu(a) => return self.on_menu_ask(id, hid, &a),
            ToBrowser::MenuFile(f) => return self.on_menu_file(hid, f),
            ToBrowser::KeyFree(seq) => return self.on_key_free(id, seq),
            ToBrowser::BeforeUnloadDone { id: ask, block } => {
                return self.on_unload_done(id, hid, ask, block)
            }
            m => m,
        };
        let hwnd = self.win.as_ref().and_then(|w| window_hwnd(&w.window));
        let visible = active && !self.hidden;
        let Some(h) = self
            .tabs
            .get(id)
            .and_then(|t| t.content.as_ref())
            .and_then(|c| c.frames.host(hid))
        else {
            return;
        };
        let caller = crate::platform_ui::Caller {
            host: hid,
            visible,
            send: h.sender(),
        };
        match m {
            ToBrowser::Platform {
                id: rid,
                method,
                args,
            } => {
                if self.on_pip_call(id, hid, rid, &method, &args) {
                    return;
                }
                let mut ui = self.shared.platform_ui.borrow_mut();
                ui.call(&caller, hwnd, rid, &method, args);
            }
            ToBrowser::RequestPermission {
                id: rid,
                kind,
                prompt,
                gesture,
            } => {
                let mut ui = self.shared.platform_ui.borrow_mut();
                ui.permission(&caller, rid, kind, prompt, gesture);
            }
            ToBrowser::PickFile {
                id: rid,
                accept,
                multiple,
            } => self.pick_files(id, Some(hid), rid, accept, multiple),
            _ => {}
        }
    }

    /// Seletor de arquivos do sistema (`<input type="file">`), fora da
    /// thread da janela. `from`: o quadro que pediu.
    pub(super) fn pick_files(
        &self,
        id: TabId,
        from: Option<u64>,
        pick_id: u32,
        accept: String,
        multiple: bool,
    ) {
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new()
            .name("rush-file-picker".into())
            .spawn(move || {
                let paths = rush_sys::open_file_dialog(&accept, multiple);
                let mut files = Vec::new();
                for path in paths.into_iter().take(rush_ipc::MAX_PICKED_FILES) {
                    let Ok(meta) = std::fs::metadata(&path) else {
                        continue;
                    };
                    if meta.len() as usize > rush_ipc::MAX_PICKED_FILE_BYTES {
                        continue;
                    }
                    let Ok(bytes) = std::fs::read(&path) else {
                        continue;
                    };
                    if bytes.len() > rush_ipc::MAX_PICKED_FILE_BYTES {
                        continue;
                    }
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "file".into());
                    let mime = guess_picked_mime(&path).to_string();
                    let last_modified = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map_or(0, |d| d.as_millis() as u64);
                    files.push(rush_ipc::PickedFile {
                        name,
                        mime,
                        bytes,
                        last_modified,
                    });
                }
                let _ = proxy.send_event(UserEvent::FilePicked {
                    tab: id,
                    host: from,
                    id: pick_id,
                    files,
                });
            });
    }

    // -------------------------------------------------------- composição

    /// Junta os quadros de dentro dos quadros, antes de compor.
    pub(super) fn prepare_frames(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        if let Some(c) = self.tabs.active_mut().content.as_mut() {
            if !c.frames.is_empty() {
                c.frames.prepare();
            }
        }
    }

    /// Os quadros da aba ativa sobre a página já copiada em `px`.
    pub(super) fn compose_frames(&self, px: &mut [u32], clip: Rect, phys: Rect) {
        if self.tabs.is_empty() {
            return;
        }
        let Some(c) = self.tabs.active().content.as_ref() else {
            return;
        };
        if c.frames.is_empty() {
            return;
        }
        c.frames.compose(
            px,
            self.frame_size.0 as usize,
            (phys.x as i32, phys.y as i32),
            &self.page_px,
            self.page_size.0 as usize,
            clip.intersect(&phys).translate(-phys.x, -phys.y),
        );
    }
}
