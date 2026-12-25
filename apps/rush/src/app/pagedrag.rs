//! O arrasto na janela: a imagem que acompanha o ponteiro, o que acontece ao
//! soltar fora da página, e os arquivos, links e textos de outros programas
//! soltos dentro dela. Quem conduz é `crate::frames` (`frames/drag.rs`).

use std::path::PathBuf;

use rush_gfx::{Radii, Rect};
use rush_ipc::{DragKind, Effects, MenuCmd, PickedFile, ToRenderer, Verdict};
use rush_sys::{DropKeys, DropReply, Dropped, Offer};

use super::*;
use crate::frames::PATIENCE;

/// Transparência da imagem do arrasto (a do Chrome).
const GHOST: f32 = 0.7;

/// O que veio de outro programa.
#[derive(Default)]
pub(super) struct Incoming {
    /// O que se sabe antes de soltar, com o ponteiro na janela.
    offer: Option<Offer>,
    keys: DropKeys,
    /// Solto na página, à espera da resposta dela.
    waiting: Option<(u64, TabId, Dropped)>,
    count: u64,
}

/// Os tipos que a página vê antes de soltar.
fn kinds_of(o: &Offer) -> Vec<DragKind> {
    let text = |mime: &str| DragKind {
        file: false,
        mime: mime.into(),
    };
    match o {
        Offer::Url => vec![text("text/uri-list"), text("text/plain")],
        Offer::Text => vec![text("text/plain")],
        Offer::Files(ext) => ext
            .iter()
            .take(rush_ipc::MAX_DRAG_ITEMS)
            .map(|e| DragKind {
                file: true,
                mime: guess_picked_mime(Path::new(&format!("a.{e}"))).into(),
            })
            .collect(),
    }
}

/// O que foi solto numa parte do navegador: o endereço, ou o texto.
fn chosen(items: &[(String, String)]) -> Option<Dropped> {
    let get = |k: &str| items.iter().find(|i| i.0 == k).map(|i| i.1.as_str());
    let url = get("text/uri-list").and_then(|l| {
        l.lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with('#'))
    });
    match url {
        Some(u) => Some(Dropped::Url(u.into())),
        None => get("text/plain")
            .filter(|t| !t.trim().is_empty())
            .map(|t| Dropped::Text(t.into())),
    }
}

/// Os arquivos que a pessoa escolheu ou soltou, com os limites da mensagem.
/// O caminho não vai junto; pastas ficam de fora.
pub fn read_files(paths: Vec<PathBuf>) -> Vec<PickedFile> {
    let mut left = rush_ipc::MAX_FILES_BYTES;
    let mut files = Vec::new();
    for path in paths.into_iter().take(rush_ipc::MAX_PICKED_FILES) {
        let max = left.min(rush_ipc::MAX_PICKED_FILE_BYTES);
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() || meta.len() > max as u64 {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if bytes.len() > max {
            continue;
        }
        left -= bytes.len();
        let name = path
            .file_name()
            .map_or_else(|| "file".into(), |n| n.to_string_lossy().into_owned());
        let last_modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_millis() as u64);
        files.push(PickedFile {
            name,
            mime: guess_picked_mime(&path).to_string(),
            bytes,
            last_modified,
        });
    }
    files
}

/// A resposta para o outro programa. Os arquivos dele nunca são movidos.
fn reply_of(v: Option<Verdict>) -> DropReply {
    match v {
        Some(Verdict::Refused) => DropReply::No,
        Some(Verdict::Take(Effects::LINK)) => DropReply::Link,
        _ => DropReply::Copy,
    }
}

impl App {
    /// Um ponto da página, que não é o da barra nem o da lista de abas.
    fn card_middle(&self) -> (f32, f32) {
        let c = self.geom().card;
        (c.x + c.w / 2.0, c.y + c.h / 2.0)
    }

    pub(super) fn page_frames(&self) -> Option<&crate::frames::Frames> {
        if self.tabs.is_empty() {
            return None;
        }
        Some(&self.tabs.active().content.as_ref()?.frames)
    }

    /// Algo da página está sendo arrastado por esta janela.
    pub(super) fn page_dragging(&self) -> bool {
        self.page_frames()
            .is_some_and(|f| f.dragging() && !f.drag_foreign())
    }

    /// Desiste do arrasto que está na página.
    pub(super) fn cancel_page_drag(&mut self) {
        if !self.tabs.is_empty() {
            let id = self.tabs.active().id;
            self.with_frames(id, true, |f, _, root| f.drag_cancel(root));
        }
    }

    /// O que uma entrada mudou no arrasto.
    pub(super) fn drag_moved(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let id = self.tabs.active().id;
        let content = self.tabs.active_mut().content.as_mut();
        let fx = content.map(|c| c.frames.drag_effects()).unwrap_or_default();
        for e in fx {
            self.frame_effect(id, true, e);
        }
    }

    /// Com um arrasto da página: o movimento é dele.
    pub(super) fn drag_mouse_move(&mut self, x: f32, y: f32) -> bool {
        if !self.page_dragging() {
            return false;
        }
        let on_page = self.hit(x, y) == Hit::Page;
        let g = self.geom();
        let on_ui = !on_page && g.panel.is_some_and(|p| p.contains(x, y));
        self.hover = if on_page { Hit::Page } else { Hit::None };
        self.drop_at = on_ui.then_some((x, y));
        if on_page {
            self.mouse_in_page = true;
            let (card, zoom) = (g.card, self.active_zoom());
            let (x, y) = ((x - card.x) / zoom, (y - card.y) / zoom);
            self.send_input(InputEvent::MouseMove { x, y }, false);
        } else if std::mem::take(&mut self.mouse_in_page) {
            self.send_input(InputEvent::MouseLeave, false);
        }
        if on_ui {
            // A barra e a lista de abas aceitam links e textos.
            let takes = self
                .page_frames()
                .is_some_and(|f| chosen(f.drag_items()).is_some());
            self.show_cursor(Pointer::from_css(if takes { "copy" } else { "no-drop" }));
        } else {
            self.show_cursor(self.page_cursor);
        }
        self.redraw();
        true
    }

    /// Soltou fora da página: um link ou texto na barra ou na lista de abas
    /// abre, como o que vem de outro programa. No resto, desiste.
    pub(super) fn drag_mouse_release(&mut self) -> bool {
        if !self.page_dragging() {
            return false;
        }
        let at = self.drop_at.take();
        let (x, y) = self.mouse;
        if self.hit(x, y) == Hit::Page {
            return false;
        }
        self.page_mouse_down = false;
        let what = at.and_then(|_| chosen(self.page_frames()?.drag_items()));
        self.cancel_page_drag();
        if let Some(d) = what {
            self.open_dropped(d, (x, y));
        }
        self.update_cursor();
        self.redraw();
        true
    }

    /// Durante um arrasto, o teclado só tem o Esc e os modificadores.
    pub(super) fn drag_key(&mut self, ev: &KeyEvent) -> bool {
        if !self.page_dragging() {
            return false;
        }
        if let Some(key) = key_name(&ev.logical_key) {
            self.drag_key_named(key, ev.state == ElementState::Pressed);
        }
        true
    }

    pub(super) fn drag_key_named(&mut self, key: String, down: bool) {
        let mods = self.page_mods();
        let code = String::new();
        let esc = down && key == "Escape";
        self.send_input(
            if down {
                InputEvent::KeyDown {
                    key,
                    code,
                    text: String::new(),
                    mods,
                    repeat: false,
                }
            } else {
                InputEvent::KeyUp { key, code, mods }
            },
            false,
        );
        if esc {
            // O botão ainda está apertado, mas já não é da página.
            self.page_mouse_down = false;
            self.drop_at = None;
            self.update_cursor();
        }
    }

    /// A imagem que acompanha o ponteiro, sempre dentro do cartão: o que a
    /// página desenha não cobre a interface do navegador.
    pub(super) fn paint_page_drag(&self, p: &mut Painter, card: Rect) {
        let Some((img, (dx, dy), (x, y))) = self.page_frames().and_then(|f| f.drag_image()) else {
            return;
        };
        let phys = card_px(card, self.scale);
        let k = self.active_zoom() * self.scale;
        let at = Rect::new(
            (phys.x + x * k).round() - dx as f32,
            (phys.y + y * k).round() - dy as f32,
            img.width as f32,
            img.height as f32,
        );
        p.c.draw_image(img, at, at.intersect(&phys), &Radii::default(), GHOST);
    }

    // ------------------------------------------------- de outros programas

    fn drop_reply(&self, r: DropReply) {
        if let Some(d) = self.win.as_ref().and_then(|w| w.drops.as_ref()) {
            d.reply(r);
        }
    }

    pub(super) fn drop_entered(&mut self, o: Offer) {
        self.incoming.offer = Some(o);
        self.incoming.keys = DropKeys::default();
    }

    /// O ponteiro anda com algo de outro programa. `at`: na janela.
    pub(super) fn drop_over(&mut self, at: Option<(f32, f32)>, keys: DropKeys) {
        if at == self.drop_at && keys == self.incoming.keys {
            return;
        }
        self.incoming.keys = keys;
        self.drop_at = at;
        self.drop_ask();
        self.drop_reply(reply_of(self.drop_verdict()));
        self.redraw();
    }

    /// Pergunta à página embaixo do ponteiro se ela quer. `true`: perguntou.
    fn drop_ask(&mut self) -> bool {
        let page = |s: &Self, (x, y)| s.hit(x, y) == Hit::Page && !s.sheet_shown();
        let at = self.drop_at.filter(|p| page(self, *p));
        let there = self.page_frames().is_some_and(|f| f.drag_foreign());
        let (Some((x, y)), Some(o)) = (at, self.incoming.offer.as_ref()) else {
            if there {
                self.send_input(InputEvent::MouseLeave, false);
            }
            return false;
        };
        let k = self.incoming.keys;
        let mods = Mods {
            ctrl: k.ctrl,
            shift: k.shift,
            alt: k.alt,
            meta: false,
        };
        let kinds = (!there).then(|| kinds_of(o));
        if kinds.is_some() {
            self.cancel_page_drag();
        }
        if let Some(c) = self.tabs.active_mut().content.as_mut() {
            if let Some(kinds) = kinds {
                c.frames.drag_enter(kinds, Effects::ALL);
            }
            c.frames.drag_mods(mods);
        }
        let (card, zoom) = (self.geom().card, self.active_zoom());
        let (x, y) = ((x - card.x) / zoom, (y - card.y) / zoom);
        self.send_input(InputEvent::MouseMove { x, y }, false);
        true
    }

    /// O que a página de baixo respondeu, se o ponteiro está nela.
    fn drop_verdict(&self) -> Option<Verdict> {
        let (x, y) = self.drop_at?;
        if self.hit(x, y) != Hit::Page {
            return None;
        }
        self.page_frames()?.drag_verdict()
    }

    /// O que veio de fora vai abrir numa aba (e não ficar com a página)?
    pub(super) fn drop_opens(&self) -> bool {
        if self.page_dragging() {
            return self
                .page_frames()
                .is_some_and(|f| chosen(f.drag_items()).is_some());
        }
        let page = self
            .drop_at
            .is_some_and(|(x, y)| self.hit(x, y) == Hit::Page);
        !page || self.drop_verdict() == Some(Verdict::Unwanted)
    }

    pub(super) fn drop_left(&mut self) {
        self.drop_at = None;
        self.incoming.offer = None;
        if self.page_frames().is_some_and(|f| f.drag_foreign()) {
            self.cancel_page_drag();
        }
        self.redraw();
    }

    /// Soltou. A página responde antes; se ela não quer (ou não responde),
    /// abre em abas.
    pub(super) fn drop_landed(&mut self, at: Option<(f32, f32)>, keys: DropKeys, what: Dropped) {
        self.incoming.keys = keys;
        self.drop_at = at;
        let asked = self.drop_ask();
        self.drop_at = None;
        self.incoming.offer = None;
        self.redraw();
        let Some((x, y)) = at else { return };
        if !asked {
            return self.open_dropped(what, (x, y));
        }
        self.incoming.count += 1;
        let (n, tab) = (self.incoming.count, self.tabs.active().id);
        self.incoming.waiting = Some((n, tab, what));
        let proxy = self.proxy.clone();
        let win = self.window_id();
        let _ = std::thread::Builder::new()
            .name("rush-drop-wait".into())
            .spawn(move || {
                std::thread::sleep(PATIENCE);
                if let Some(win) = win {
                    let _ = proxy.send_event(UserEvent::DropLate(win, n));
                }
            });
        let (card, zoom) = (self.geom().card, self.active_zoom());
        self.note_activation();
        self.send_input(
            InputEvent::MouseUp {
                x: (x - card.x) / zoom,
                y: (y - card.y) / zoom,
                button: Button::Left,
                mods: Mods {
                    ctrl: keys.ctrl,
                    shift: keys.shift,
                    alt: keys.alt,
                    meta: false,
                },
            },
            false,
        );
    }

    /// A página não respondeu a tempo.
    pub(super) fn drop_late(&mut self, n: u64) {
        if self.incoming.waiting.as_ref().is_some_and(|w| w.0 == n) {
            if let Some((_, tab, what)) = self.incoming.waiting.take() {
                self.with_frames(tab, true, |f, _, root| f.drag_cancel(root));
                self.open_dropped(what, self.card_middle());
            }
        }
    }

    /// A página respondeu sobre o que foi solto nela.
    pub(super) fn drop_answered(&mut self, id: TabId, v: Verdict) {
        let Some((_, tab, what)) = self.incoming.waiting.take() else {
            return;
        };
        match v {
            Verdict::Refused => {}
            Verdict::Take(_) if tab == id => match what {
                Dropped::Files(paths) => {
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new()
                        .name("rush-drop-read".into())
                        .spawn(move || {
                            let files = read_files(paths);
                            let _ = proxy.send_event(UserEvent::DropRead { tab, files });
                        });
                }
                Dropped::Url(u) => {
                    let items = vec![
                        ("text/uri-list".to_string(), u.clone()),
                        ("text/plain".to_string(), u),
                    ];
                    self.drop_give(tab, items, Vec::new());
                }
                Dropped::Text(t) => {
                    self.drop_give(tab, vec![("text/plain".to_string(), t)], Vec::new());
                }
            },
            _ => self.open_dropped(what, self.card_middle()),
        }
    }

    pub(super) fn drop_give(
        &mut self,
        tab: TabId,
        items: Vec<(String, String)>,
        files: Vec<PickedFile>,
    ) {
        let active = self.is_active(tab);
        self.with_frames(tab, active, |f, _, root| f.drag_give(root, items, files));
    }

    // ------------------------------------------------------------- colar

    /// Cola na página o que há na área de transferência. `false`: nada.
    pub(super) fn paste_into_page(&mut self, plain: bool) -> bool {
        self.paste_clip(plain, |s, m| {
            s.send_input(
                match m {
                    Pasted::Text(t) => InputEvent::Paste(t),
                    Pasted::Rich(c) => InputEvent::PasteClip(c),
                },
                true,
            );
        })
    }

    /// Lê a área de transferência e entrega a `give`. Uma imagem ainda por
    /// comprimir passa por uma thread, e chega por [`UserEvent::Pasted`].
    fn paste_clip(&mut self, plain: bool, give: impl FnOnce(&mut Self, Pasted)) -> bool {
        use rush_sys::clip::ClipImage;
        if plain {
            let Some(t) = rush_sys::clipboard_get() else {
                return false;
            };
            give(self, Pasted::Text(t));
            return true;
        }
        let limits = (rush_ipc::MAX_PASTE_HTML, rush_ipc::MAX_PASTE_IMAGE);
        let rich = rush_sys::clipboard_rich(limits);
        let mut clip = rush_ipc::Clip {
            text: rich.text.unwrap_or_default(),
            html: rich.html,
            image: None,
        };
        match rich.image {
            Some(ClipImage::Dib(b)) if !self.tabs.is_empty() => {
                let t = self.tabs.active();
                let (tab, url) = (t.id, t.url().to_string());
                let proxy = self.proxy.clone();
                return std::thread::Builder::new()
                    .name("rush-paste".into())
                    .spawn(move || {
                        clip.image = rush_sys::clip::dib_rgba(&b)
                            .and_then(|(w, h, px)| rush_image::encode_png_rgba(&px, w, h).ok());
                        let _ = proxy.send_event(UserEvent::Pasted { tab, url, clip });
                    })
                    .is_ok();
            }
            Some(ClipImage::Png(p)) => clip.image = Some(p),
            _ => {}
        }
        if clip == rush_ipc::Clip::default() {
            return false;
        }
        give(self, Pasted::Rich(Box::new(clip.fit())));
        true
    }

    /// A imagem ficou pronta: só vale na mesma aba e no mesmo endereço.
    pub(super) fn pasted(&mut self, tab: TabId, url: &str, clip: rush_ipc::Clip) {
        if self.is_active(tab)
            && self.tabs.active().url() == url
            && clip != rush_ipc::Clip::default()
        {
            self.send_input(InputEvent::PasteClip(Box::new(clip.fit())), true);
        }
    }

    /// "Colar" do menu de contexto.
    pub(super) fn paste_from_menu(&mut self, plain: bool) {
        self.paste_clip(plain, |s, m| {
            s.menu_send(match m {
                Pasted::Text(t) => MenuCmd::Paste(t),
                Pasted::Rich(c) => MenuCmd::PasteClip(c),
            });
        });
    }

    /// Manda ao quadro que pediu os arquivos escolhidos.
    pub(super) fn send_picked(
        &self,
        tab: TabId,
        host: Option<u64>,
        id: u32,
        files: Vec<PickedFile>,
    ) {
        let content = self.tabs.get(tab).and_then(|t| t.content.as_ref());
        if let Some(h) = content.and_then(|c| match host {
            Some(hid) => c.frames.host(hid),
            None => c.host.as_ref(),
        }) {
            h.send(&ToRenderer::FilePicked { id, files });
        }
    }
}

enum Pasted {
    Text(String),
    Rich(Box<rush_ipc::Clip>),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn before_the_drop_only_the_kinds() {
        let k = kinds_of(&Offer::Files(vec![
            "png".into(),
            "xyz".into(),
            String::new(),
        ]));
        let seen: Vec<_> = k.iter().map(|k| (k.file, k.mime.as_str())).collect();
        let any = "application/octet-stream";
        assert_eq!(seen, [(true, "image/png"), (true, any), (true, any)]);
        assert_eq!(kinds_of(&Offer::Files(vec![String::new(); 90])).len(), 64);
    }

    #[test]
    fn a_link_dropped_on_the_browser_is_its_address() {
        let i = |k: &str, v: &str| (k.to_string(), v.to_string());
        let list = "# nome\r\nhttps://a.test/\r\nhttps://b.test/";
        assert_eq!(
            chosen(&[i("text/plain", "x"), i("text/uri-list", list)]),
            Some(Dropped::Url("https://a.test/".into()))
        );
        assert_eq!(
            chosen(&[i("text/plain", "gatos")]),
            Some(Dropped::Text("gatos".into()))
        );
        assert_eq!(chosen(&[i("application/x-meu", "1")]), None);
        assert_eq!(chosen(&[i("text/plain", " ")]), None);
    }

    #[test]
    fn the_other_program_never_hears_move() {
        assert_eq!(
            reply_of(Some(Verdict::Take(Effects::MOVE))),
            DropReply::Copy
        );
        assert_eq!(
            reply_of(Some(Verdict::Take(Effects::LINK))),
            DropReply::Link
        );
        assert_eq!(reply_of(Some(Verdict::Refused)), DropReply::No);
        assert_eq!(reply_of(Some(Verdict::Unwanted)), DropReply::Copy);
        assert_eq!(reply_of(None), DropReply::Copy);
    }

    #[test]
    fn files_are_read_without_their_path() {
        let dir = std::env::temp_dir().join(format!("rush-soltar-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("pasta")).unwrap();
        std::fs::write(dir.join("foto.png"), [1, 2]).unwrap();
        let big = std::fs::File::create(dir.join("grande.bin")).unwrap();
        big.set_len(rush_ipc::MAX_PICKED_FILE_BYTES as u64 + 1)
            .unwrap();
        drop(big);
        let paths = ["pasta", "grande.bin", "sumiu.txt", "foto.png"];
        let f = read_files(paths.iter().map(|p| dir.join(p)).collect());
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(f.len(), 1);
        assert_eq!(
            (f[0].name.as_str(), f[0].mime.as_str()),
            ("foto.png", "image/png")
        );
        assert_eq!(f[0].bytes, [1, 2]);
        assert!(f[0].last_modified > 0);
    }
}
