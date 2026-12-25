//! As promessas de `play()`: cumpridas quando há o que tocar, recusadas
//! quando a fonte falha, a página pausa ou troca a fonte antes disso.

use rush_js::{Runtime, Value};

use crate::dom;
use crate::state::{State, Task};
use rush_dom::NodeId;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    Started,
    Aborted,
    Failed,
    Refused,
}

/// O estado de `id` mudou: a espera acabou?
pub(crate) fn settle(s: &mut State, id: NodeId) {
    let Some(m) = s.media.get(&id).filter(|m| m.play_waits) else {
        return;
    };
    let outcome = if m.error {
        Outcome::Failed
    } else if m.ready_state >= 3 && (!m.paused || m.ended) {
        Outcome::Started
    } else if m.paused {
        Outcome::Aborted
    } else {
        return;
    };
    finish(s, id, outcome);
}

pub(crate) fn finish(s: &mut State, id: NodeId, outcome: Outcome) {
    if let Some(m) = s.media.get_mut(&id).filter(|m| m.play_waits) {
        m.play_waits = false;
        s.tasks.push_back(Task::Played(id, outcome));
    }
}

/// O navegador não deixou tocar: a mídia volta a ficar pausada.
pub(crate) fn refuse(s: &mut State, id: NodeId) {
    if s.media.get(&id).is_some_and(|m| !m.paused) {
        finish(s, id, Outcome::Refused);
        dom::media_pause_node(s, id);
    }
}

/// A tarefa [`Task::Played`].
pub(crate) fn run(rt: &mut Runtime, id: NodeId, outcome: Outcome) {
    let el = crate::wrap::wrap(rt, id);
    let n = match outcome {
        Outcome::Started => 0.0,
        Outcome::Aborted => 1.0,
        Outcome::Failed => 2.0,
        Outcome::Refused => 3.0,
    };
    dom::call_hook(rt, "mediaPlayed", &[el, Value::Number(n)]);
}
