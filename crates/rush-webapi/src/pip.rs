//! Picture-in-picture, do lado da página: quem pode sair para a janela
//! flutuante e o aviso no lugar do vídeo. A API está em `pip.js`; a janela,
//! no processo do navegador.

use rush_dom::NodeId;
use rush_js::{Runtime, Value};

use crate::dom::{self, arg, node_arg, R};
use crate::state::{with, MediaCmd, State, Task};

/// Por que `id` não pode sair, como "Nome: mensagem".
fn refusal(s: &State, id: NodeId) -> Option<&'static str> {
    let e = s.doc.element(id)?;
    if &*e.tag != "video" {
        return Some("InvalidStateError: The element is not a video");
    }
    if e.attr("disablepictureinpicture").is_some() {
        return Some("InvalidStateError: \"disablePictureInPicture\" attribute is present.");
    }
    let m = s.media.get(&id);
    if m.is_some_and(|m| m.media_keys.is_some()) {
        return Some("NotSupportedError: Protected video cannot be shown in Picture-in-Picture.");
    }
    if m.map_or(true, |m| m.ready_state == 0) {
        return Some("InvalidStateError: Metadata for the video element are not loaded yet.");
    }
    if m.map_or(true, |m| m.video_size.is_none()) {
        return Some("InvalidStateError: The video element has no video track.");
    }
    None
}

/// Vale oferecer a janela flutuante a `id` (no botão e no menu)?
pub(crate) fn offered(s: &State, id: NodeId) -> bool {
    s.platform.port.is_some() && refusal(s, id).is_none()
}

/// Entra ou sai, a pedido dos controles ou do menu do navegador.
pub(crate) fn toggle(rt: &mut Runtime, id: NodeId) {
    let el = crate::wrap::wrap(rt, id);
    dom::call_hook(rt, "mediaPip", &[el]);
}

/// Algo saiu do documento, ou o vídeo passou a ser protegido: confere, numa
/// tarefa, se o que está na janela ainda pode ficar.
pub(crate) fn recheck(s: &mut State) {
    if s.pip.is_some() {
        s.tasks.push_back(Task::Pip);
    }
}

/// A tarefa [`Task::Pip`]. `left`: tirado do documento (só mudar de lugar
/// não fecha).
pub(crate) fn run(rt: &mut Runtime) {
    let gone = with(|s| {
        s.pip.is_some_and(|(id, inside)| {
            let left = inside && !s.doc.is_connected(id);
            left || s.media.get(&id).is_some_and(|m| m.media_keys.is_some())
        })
    });
    if gone {
        dom::call_hook(rt, "pipClose", &[]);
    }
}

/// `N.pipAsk(video)`: o número da mídia, ou por que não.
fn pip_ask(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = node_arg(rt, args, 0)?;
    Ok(match with(|s| refusal(s, id)) {
        Some(why) => rt.new_string(why),
        None => Value::Number(f64::from(id.0)),
    })
}

/// `N.pipSet(video | null)`: quem está na janela.
fn pip_set(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = match arg(args, 0) {
        Value::Null | Value::Undefined => None,
        _ => Some(node_arg(rt, args, 0)?),
    };
    with(|s| {
        let old = std::mem::replace(&mut s.pip, id.map(|id| (id, s.doc.is_connected(id))));
        rush_layout::media_ui::set_away(id);
        for n in [old.map(|o| o.0), id].into_iter().flatten() {
            crate::media_ui::refresh(s, n);
            s.doc.touch_node(n);
        }
        // Parado, o motor não manda quadros: buscar o mesmo ponto traz o que
        // a janela mostra ao abrir.
        let still =
            id.and_then(|id| Some((id, s.media.get(&id).filter(|m| m.paused && !m.ended)?)));
        if let Some((id, m)) = still {
            s.media_cmds.push((id.0, MediaCmd::Seek(m.current_time)));
        }
    });
    Ok(Value::Undefined)
}

pub(crate) fn install(rt: &mut Runtime, n: Value) {
    rt.define_function(n, "pipAsk", pip_ask, 1);
    rt.define_function(n, "pipSet", pip_set, 1);
}
