//! Legendas (`<track>` e `addTextTrack`): a ponte entre os objetos
//! (`tracks.js`), o relógio da mídia e o desenho ([`rush_layout::cues`]).
//!
//! O JS diz quais falas valem agora e quando isso muda; aqui fica só a
//! hora de perguntar de novo.

use rush_dom::NodeId;
use rush_js::embed as E;
use rush_js::{Runtime, Value};
use rush_layout::cues::{self, Side};

use crate::dom::{arg, node_arg, num_arg, str_arg};
use crate::state::{with, State, Task};
use crate::webvtt::{self, Token};

type R = Result<Value, Value>;

/// Falas à vista de uma vez; mais que isso não cabe em vídeo nenhum.
const MAX_SHOWN: usize = 32;

/// O que se sabe das faixas de uma mídia.
pub(crate) struct Info {
    /// Nome de cada legenda que dá para escolher.
    pub labels: Vec<String>,
    /// A que está à vista.
    pub on: Option<usize>,
    /// A última que esteve (volta com a tecla C).
    pub last: usize,
    /// Tempo da mídia na última conferência.
    at: f64,
    /// Tempo da mídia em que alguma fala entra ou sai.
    next: f64,
}

#[derive(Default)]
pub(crate) struct Tracks {
    pub info: rush_dom::NodeMap<Info>,
    /// Com [`Task::Cues`] na fila; `true`: o tempo pulou.
    asked: rush_dom::NodeMap<bool>,
}

fn has_track(s: &State, id: NodeId) -> bool {
    s.tracks.info.contains_key(&id) || s.doc.children(id).any(|c| s.doc.is_tag(c, "track"))
}

/// Pede ao JS para acertar as falas de `id`.
fn ask(s: &mut State, id: NodeId, jumped: bool) {
    if let Some(j) = s.tracks.asked.get_mut(&id) {
        *j |= jumped;
        return;
    }
    s.tracks.asked.insert(id, jumped);
    s.tasks.push_back(Task::Cues(id));
}

/// O motor avisou o tempo de `id`: passou da hora de trocar uma fala, ou
/// voltou (repetição)?
pub(crate) fn moved(s: &mut State, id: NodeId) {
    let now = s.media.get(&id).map_or(0.0, |m| m.current_time);
    if let Some(i) = s.tracks.info.get(&id) {
        if now >= i.next || now + 0.5 < i.at {
            ask(s, id, false);
        }
    }
}

/// O tempo de `id` pulou (busca, fonte nova).
pub(crate) fn jumped(s: &mut State, id: NodeId) {
    if has_track(s, id) {
        ask(s, id, true);
    }
}

/// `node` (ou algo dentro dele) entrou na página, saiu ou mudou: as mídias
/// com faixas conferem a lista.
pub(crate) fn track_changed(s: &mut State, track: NodeId) {
    if let Some(p) = s.doc.parent(track).filter(|p| is_media(s, *p)) {
        ask(s, p, false);
    }
}

pub(crate) fn tree_left(s: &mut State, node: NodeId) {
    let gone = std::iter::once(node)
        .chain(s.doc.descendants(node))
        .any(|n| s.doc.is_tag(n, "track"));
    if gone {
        let all: Vec<NodeId> = s.tracks.info.keys().copied().collect();
        for id in all {
            ask(s, id, false);
        }
    }
}

pub(crate) fn is_media(s: &State, id: NodeId) -> bool {
    matches!(s.doc.tag(id), Some("video" | "audio"))
}

/// Mídias tocando com uma troca de fala marcada, e daqui a quantos ms.
fn due(s: &State) -> impl Iterator<Item = (NodeId, f64)> + '_ {
    s.tracks.info.iter().filter_map(|(&id, i)| {
        let m = s.media.get(&id).filter(|m| !m.paused && !m.seeking)?;
        let left = (i.next - crate::dom::media_time(s, id)) * 1000.0 / m.rate;
        // Parada à espera da rede, o relógio não anda até o motor avisar.
        let live = m.reported_at.is_some_and(|at| s.now() - at < 500.0);
        (left.is_finite() && (live || left <= 0.0)).then_some((id, left))
    })
}

pub(crate) fn wake(s: &State, frame: f64) -> Option<f64> {
    due(s)
        .map(|(_, left)| (s.now() + left).max(frame))
        .reduce(f64::min)
}

pub(crate) fn tick(s: &mut State) {
    let ids: Vec<NodeId> = due(s).filter(|d| d.1 <= 0.0).map(|d| d.0).collect();
    for id in ids {
        if let Some(i) = s.tracks.info.get_mut(&id) {
            i.next = f64::INFINITY;
        }
        ask(s, id, false);
    }
}

/// A tarefa [`Task::Cues`].
pub(crate) fn run(rt: &mut Runtime, id: NodeId) {
    let jumped = with(|s| s.tracks.asked.remove(&id)).unwrap_or(false);
    let el = crate::wrap::wrap(rt, id);
    crate::dom::call_hook(rt, "mediaTracks", &[el, Value::Bool(jumped)]);
}

/// Mostra a legenda `i` (`None`: nenhuma).
pub(crate) fn choose(rt: &mut Runtime, id: NodeId, i: Option<usize>) {
    let el = crate::wrap::wrap(rt, id);
    let i = i.map_or(-1.0, |i| i as f64);
    crate::dom::call_hook(rt, "mediaCaption", &[el, Value::Number(i)]);
}

// ----------------------------------------------------------------- nativas

/// `N.mediaSync(mídia)`: uma faixa mudou no JS.
fn media_sync(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = node_arg(rt, args, 0)?;
    with(|s| ask(s, id, false));
    Ok(Value::Undefined)
}

fn text(rt: &mut Runtime, s: &str) -> Value {
    rt.new_string(s)
}

/// `N.vttParse(texto)`: as falas (cada uma um array na ordem de `Cue`) ou
/// `null` se não é WebVTT.
fn vtt_parse(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let src = str_arg(rt, args, 0)?;
    let Some(cues) = webvtt::parse(&src) else {
        return Ok(Value::Null);
    };
    let mut out = Vec::with_capacity(cues.len());
    for c in cues {
        let auto = |rt: &mut Runtime, v: Option<f64>| match v {
            Some(n) => Value::Number(n),
            None => text(rt, "auto"),
        };
        let v = [
            text(rt, &c.id),
            Value::Number(c.start),
            Value::Number(c.end),
            text(rt, &c.text),
            text(rt, c.vertical),
            Value::Bool(c.snap),
            auto(rt, c.line),
            text(rt, c.line_align),
            auto(rt, c.position),
            text(rt, c.position_align),
            Value::Number(c.size),
            text(rt, c.align),
        ];
        out.push(rt.new_array(&v));
    }
    Ok(rt.new_array(&out))
}

/// `N.vttTokens(texto)`: `['text', t]`, `['open', marca, classes, nota]`,
/// `['close']` e `['time', t]`.
fn vtt_tokens(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let src = str_arg(rt, args, 0)?;
    let mut out = Vec::new();
    for t in webvtt::tokens(&src) {
        let v: Vec<Value> = match t {
            Token::Text(t) => vec![text(rt, "text"), text(rt, &t)],
            Token::Open { tag, classes, note } => vec![
                text(rt, "open"),
                text(rt, tag),
                text(rt, &classes.join(" ")),
                text(rt, &note),
            ],
            Token::Close => vec![text(rt, "close")],
            Token::Time(t) => vec![text(rt, "time"), text(rt, &webvtt::stamp(t))],
        };
        out.push(rt.new_array(&v));
    }
    Ok(rt.new_array(&out))
}

fn side(s: &str) -> Option<Side> {
    Some(match s {
        "start" | "left" | "line-left" => Side::Start,
        "center" => Side::Center,
        "end" | "right" | "line-right" => Side::End,
        _ => return None,
    })
}

/// `N.mediaCues(mídia, falas, próxima, nomes, ligada)`: o que se desenha
/// agora. `falas`: oito valores por fala, na ordem lida abaixo.
fn media_cues(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = node_arg(rt, args, 0)?;
    let flat = E::array_values(rt, arg(args, 1));
    let mut list = Vec::new();
    for c in flat.chunks_exact(8).take(MAX_SHOWN) {
        let src = str_arg(rt, c, 0)?;
        let pct = |v: Value| match v {
            Value::Number(n) if n.is_finite() => Some(n as f32),
            _ => None,
        };
        let (line_side, pos_side, align) =
            (str_arg(rt, c, 3)?, str_arg(rt, c, 5)?, str_arg(rt, c, 7)?);
        list.push(cues::Cue {
            lines: webvtt::runs(&src),
            snap: matches!(c[1], Value::Bool(true)),
            line: pct(c[2]),
            line_side: side(&line_side).unwrap_or(Side::Start),
            position: pct(c[4]),
            position_side: side(&pos_side),
            size: pct(c[6]).unwrap_or(100.0),
            align: side(&align).unwrap_or(Side::Center),
        });
    }
    let next = num_arg(rt, args, 2)?;
    let names = E::array_values(rt, arg(args, 3));
    let mut labels = Vec::with_capacity(names.len());
    for i in 0..names.len() {
        labels.push(str_arg(rt, &names, i)?);
    }
    let on = num_arg(rt, args, 4)?;
    let on = (on >= 0.0).then_some(on as usize);
    with(|s| {
        let at = crate::dom::media_time(s, id);
        let last = s.tracks.info.get(&id).map_or(0, |i| i.last);
        s.tracks.info.insert(
            id,
            Info {
                labels,
                on,
                last: on.unwrap_or(last),
                at,
                next,
            },
        );
        if cues::show(id, list) {
            s.doc.touch_node(id);
        }
        crate::media_ui::refresh(s, id);
    });
    Ok(Value::Undefined)
}

pub(crate) fn install(rt: &mut Runtime, n: Value) {
    for (name, f, len) in [
        ("mediaSync", media_sync as rush_js::NativeFn, 1),
        ("mediaCues", media_cues, 5),
        ("vttParse", vtt_parse, 1),
        ("vttTokens", vtt_tokens, 1),
    ] {
        rt.define_function(n, name, f, len);
    }
}
