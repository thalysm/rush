//! O que o menu de contexto do navegador precisa da página: o cursor no
//! ponto do botão direito, a tecla Menu, o que dá para fazer no campo em
//! foco e os comandos que a pessoa escolhe.

use rush_dom::NodeId;
use rush_engine::Page;
use rush_ipc::{MediaOp, MenuEdit, MenuMedia};
use rush_js::{Runtime, Value};

use crate::dom::call_hook;
use crate::state::{with, State};
use crate::{checkpoint, dom, edit, fields, scripts, Modifiers, WebRuntime};

/// Comando de edição do menu. Vale o mesmo que o atalho, sem os eventos de
/// tecla (nenhuma foi apertada).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditCmd {
    Undo,
    Redo,
    Cut,
    Copy,
    Delete,
    SelectAll,
}

/// Botão direito em `at`: o foco vai para lá e o cursor também, a não ser
/// que o ponto esteja dentro da seleção (é sobre ela que o menu fala).
pub(crate) fn press(rt: &mut Runtime, target: NodeId, at: (f32, f32)) {
    let to = crate::find_focus_target(target);
    dom::set_focus_node(rt, to, false);
    let Some(to) = to else { return };
    if let Some(root) = with(|s| edit::focused_host(s)) {
        if with(|s| edit::host_of(&s.doc, target) == Some(root)) {
            edit::context_press(rt, root, at);
        }
    } else if with(|s| dom::is_editable_or_select(&s.doc, to)) {
        with(|s| fields::context_press(s, to, at));
    }
}

/// O que fazer num lugar editável em foco, se `target` está nele.
fn edit_state(rt: &mut Runtime, target: NodeId) -> Option<MenuEdit> {
    let focused = with(|s| s.focused.filter(|f| s.doc.is_connected(*f)))?;
    if let Some(root) = with(|s| edit::focused_host(s)) {
        if with(|s| edit::host_of(&s.doc, target)) != Some(root) {
            return None;
        }
        let r = crate::wrap::wrap(rt, root);
        let steps = match call_hook(rt, "editSteps", &[r]) {
            Value::Number(n) => n as u32,
            _ => 0,
        };
        let copy = !selected(rt).is_empty();
        return Some(with(|s| MenuEdit {
            undo: steps & 1 != 0,
            redo: steps & 2 != 0,
            copy,
            write: true,
            select_all: s.doc.children(root).next().is_some(),
            rich: !s
                .doc
                .element(root)
                .and_then(|e| e.attr("contenteditable"))
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("plaintext-only")),
        }));
    }
    (focused == target)
        .then(|| with(|s| fields::menu_state(s, focused)))
        .flatten()
}

fn selected(rt: &mut Runtime) -> String {
    let v = call_hook(rt, "selectedText", &[]);
    rt.to_rust_string(v).unwrap_or_default()
}

/// Onde o menu do teclado abre: embaixo do elemento em foco, dentro da
/// janela.
fn key_point(s: &mut State, id: NodeId) -> (f32, f32) {
    let (w, h) = s.viewport;
    let Some(b) = crate::geom::rect_in_sync(s, id) else {
        return (0.0, 0.0);
    };
    let (sx, sy) = if b.fixed { (0.0, 0.0) } else { s.scroll };
    let x = b.x - sx + (b.w / 2.0).min(12.0);
    let y = b.y - sy + b.h - (b.h / 2.0).min(2.0);
    (x.clamp(0.0, w), y.clamp(0.0, h))
}

impl WebRuntime {
    /// O texto selecionado e o que dá para fazer no campo em que o menu foi
    /// aberto.
    pub fn menu_state(&mut self, page: &mut Page, target: NodeId) -> (String, Option<MenuEdit>) {
        self.inside(page, |rt| (selected(rt), edit_state(rt, target)))
    }

    /// Tecla Menu ou `Shift+F10`: dispara `contextmenu` no elemento em foco.
    /// `None` se a página cancelou.
    pub fn menu_key(&mut self, page: &mut Page, mods: Modifiers) -> Option<(NodeId, (f32, f32))> {
        self.inside(page, |rt| {
            let focused = with(|s| s.focused.filter(|f| s.doc.is_connected(*f)));
            let target = focused
                .or_else(|| with(|s| s.doc.body()))
                .unwrap_or(NodeId::ROOT);
            let (x, y) = match focused {
                Some(id) => with(|s| key_point(s, id)),
                None => (0.0, 0.0),
            };
            let ok = crate::mouse_event(
                rt,
                "PointerEvent",
                target,
                "contextmenu",
                x,
                y,
                0,
                mods,
                true,
                true,
            );
            checkpoint(rt);
            scripts::pump(rt);
            ok.then_some((target, (x, y)))
        })
    }

    /// Faz o que o menu pediu no lugar em foco (ou na seleção da página).
    /// `false`: não havia o que fazer aqui.
    pub fn edit_command(&mut self, page: &mut Page, cmd: EditCmd) -> bool {
        let (key, ctrl) = match cmd {
            EditCmd::Undo => ("z", true),
            EditCmd::Redo => ("y", true),
            EditCmd::Cut => ("x", true),
            EditCmd::Copy => ("c", true),
            EditCmd::SelectAll => ("a", true),
            EditCmd::Delete => ("Delete", false),
        };
        let mods = Modifiers {
            ctrl,
            ..Modifiers::default()
        };
        self.inside(page, |rt| {
            let target = with(|s| {
                let f = s.focused.filter(|f| s.doc.is_connected(*f));
                f.or_else(|| s.doc.body()).unwrap_or(NodeId::ROOT)
            });
            let done = crate::handle_default_key(rt, target, key, "", mods);
            checkpoint(rt);
            scripts::pump(rt);
            with(dom::sync_caret);
            done
        })
    }

    /// O vídeo ou áudio `id`, para o menu.
    pub fn menu_media(&mut self, page: &mut Page, id: NodeId) -> Option<MenuMedia> {
        self.inside(page, |_| {
            with(|s| {
                let e = s.doc.element(id)?;
                let video = &*e.tag == "video";
                if !video && &*e.tag != "audio" {
                    return None;
                }
                let m = s.media.get(&id);
                let url = m.map(|m| m.src.clone()).filter(|u| !u.is_empty());
                let url = url.unwrap_or_else(|| dom::resolve_media_src(s, id));
                Some(MenuMedia {
                    node: id.0,
                    video,
                    url: Some(url)
                        .filter(|u| u.starts_with("http"))
                        .unwrap_or_default(),
                    paused: m.map_or(true, |m| m.paused),
                    muted: m.map_or(e.attr("muted").is_some(), |m| m.muted),
                    looped: e.attr("loop").is_some(),
                    controls: e.attr("controls").is_some(),
                    pip: s.pip.is_some_and(|p| p.0 == id),
                    can_pip: crate::pip::offered(s, id),
                })
            })
        })
    }

    /// Toca, pausa, tira o som, repete ou mostra os controles.
    pub fn media_command(&mut self, page: &mut Page, id: NodeId, op: MediaOp) {
        if id.index() >= page.doc.len() || !matches!(page.doc.tag(id), Some("video" | "audio")) {
            return;
        }
        self.inside(page, |rt| {
            let toggle = |rt: &mut Runtime, name: &str| {
                if with(|s| s.doc.element(id).is_some_and(|e| e.attr(name).is_some())) {
                    dom::remove_attr(rt, id, name);
                } else {
                    dom::set_attr(rt, id, name, "");
                }
            };
            match op {
                MediaOp::PlayPause => with(|s| {
                    if s.media.get(&id).map_or(true, |m| m.paused) {
                        dom::media_play_node(s, id);
                    } else {
                        dom::media_pause_node(s, id);
                    }
                }),
                MediaOp::Mute => with(|s| dom::media_toggle_mute_node(s, id)),
                MediaOp::Loop => toggle(rt, "loop"),
                MediaOp::Controls => toggle(rt, "controls"),
                MediaOp::Pip => crate::pip::toggle(rt, id),
            }
            checkpoint(rt);
            scripts::pump(rt);
        });
    }
}
