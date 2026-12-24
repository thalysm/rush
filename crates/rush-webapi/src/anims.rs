//! Animações e transições do CSS vistas pela página: os eventos
//! (`transitionend`, `animationstart`...) e os objetos de `getAnimations()`.
//! Quem as faz andar é o motor (`rush_engine::live`); o embutidor traz o que
//! está em curso a cada rodada e leva os comandos (`pause()`, `finish()`...).

use std::time::Instant;

use rush_dom::NodeId;
use rush_engine::live::{AnimEvent, Control, Effect, Interest};
use rush_js::{Runtime, Value};
use rush_style::anim::{Direction, FillMode};

use crate::dom::{arg, call_hook, num_arg, str_arg, R};
use crate::state::{with, State, Task};

/// Um objeto `CSSAnimation`/`CSSTransition` que ainda não terminou.
struct Watched {
    id: u64,
    /// Como estava na última rodada.
    last: Effect,
}

#[derive(Default)]
pub(crate) struct Anims {
    /// Desde quando há quem ouça cada família de eventos.
    transitions: Option<Instant>,
    animations: Option<Instant>,
    effects: Vec<Effect>,
    /// Hora da linha do tempo do motor em `synced`.
    now: f64,
    synced: Option<Instant>,
    commands: Vec<(NodeId, u64, Control)>,
    objects: Vec<Watched>,
}

/// Bits de `N.watchAnim`.
const TRANSITIONS: u8 = 1;
const ANIMATIONS: u8 = 2;

impl Anims {
    fn watch(&mut self, bits: u8) {
        let now = Instant::now();
        if bits & TRANSITIONS != 0 {
            self.transitions.get_or_insert(now);
        }
        if bits & ANIMATIONS != 0 {
            self.animations.get_or_insert(now);
        }
    }

    /// Agora, na linha do tempo do motor.
    fn clock(&self) -> f64 {
        let gone = self.synced.map_or(0.0, |t| t.elapsed().as_secs_f64());
        self.now + gone * 1000.0
    }

    /// O que a página quer ouvir; `None`: nada.
    pub fn interest(&self, now: f64) -> Option<Interest> {
        let at = |t: Option<Instant>| t.map(|t| now - t.elapsed().as_secs_f64() * 1000.0);
        let want = Interest {
            transitions: at(self.transitions),
            animations: at(self.animations),
        };
        (want.transitions.is_some() || want.animations.is_some()).then_some(want)
    }

    pub fn take_commands(&mut self) -> Vec<(NodeId, u64, Control)> {
        std::mem::take(&mut self.commands)
    }

    pub fn has_commands(&self) -> bool {
        !self.commands.is_empty()
    }

    /// Quando algum objeto termina.
    pub fn next_end(&self) -> Option<f64> {
        self.objects
            .iter()
            .filter(|o| o.last.paused_at.is_none())
            .map(|o| o.last.start + o.last.end())
            .filter(|t| t.is_finite())
            .min_by(f64::total_cmp)
    }
}

/// Um tipo de evento de animação ganhou ouvinte num atributo `on*`.
pub(crate) fn attribute(s: &mut State, name: &str) {
    if name.starts_with("ontransition") {
        s.anims.watch(TRANSITIONS);
    } else if name.starts_with("onanimation") {
        s.anims.watch(ANIMATIONS);
    }
}

/// O mesmo para o que já veio no HTML.
pub(crate) fn discover(s: &mut State, nodes: &[NodeId]) {
    let mut found = Vec::new();
    for e in nodes.iter().filter_map(|&n| s.doc.element(n)) {
        let names = e.attrs.iter().map(|a| &*a.name);
        found.extend(names.filter(|n| n.starts_with("onan") || n.starts_with("ontr")));
    }
    let found: Vec<String> = found.into_iter().map(str::to_string).collect();
    for name in found {
        attribute(s, &name);
    }
}

/// O que está em curso agora (`now` na linha do tempo do motor).
pub(crate) fn sync(s: &mut State, effects: Vec<Effect>, now: f64) {
    s.anims.now = now;
    s.anims.synced = Some(Instant::now());
    let mut done = Vec::new();
    s.anims.objects.retain_mut(|o| {
        if let Some(e) = effects.iter().find(|e| e.id == o.id) {
            o.last = e.clone();
        } else if o.last.time(now) < o.last.end() {
            done.push((o.id, false));
            return false;
        }
        let over = o.last.time(now) >= o.last.end();
        if over {
            done.push((o.id, true));
        }
        !over
    });
    s.anims.effects = effects;
    for (id, finished) in done {
        s.tasks.push_back(Task::AnimDone(id, finished));
    }
}

/// Entrega um evento.
pub(crate) fn fire(rt: &mut Runtime, e: &AnimEvent) {
    if !with(|s| e.node.index() < s.doc.len() && s.doc.is_connected(e.node)) {
        return;
    }
    let el = crate::wrap::wrap(rt, e.node);
    let kind = rt.new_string(e.type_name());
    let kind = rt.temp_root(kind);
    let name = rt.new_string(&e.name);
    let name = rt.temp_root(name);
    // Os tempos são `f32` no motor: sem o ruído da conversão.
    let elapsed = (e.elapsed * 1e6).round() / 1e6;
    call_hook(rt, "animEvent", &[el, kind, name, Value::Number(elapsed)]);
}

/// Um objeto de `getAnimations()` terminou ou foi cancelado.
pub(crate) fn done(rt: &mut Runtime, id: u64, finished: bool) {
    call_hook(
        rt,
        "animDone",
        &[Value::Number(id as f64), Value::Bool(finished)],
    );
}

/// `N.watchAnim(bits)`.
pub(crate) fn watch(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let bits = num_arg(rt, args, 0)? as u8;
    with(|s| s.anims.watch(bits));
    Ok(Value::Undefined)
}

fn row(rt: &mut Runtime, e: &Effect, now: f64) -> Value {
    let el = crate::wrap::wrap(rt, e.node);
    let name = rt.new_string(&e.names[0]);
    let name = rt.temp_root(name);
    let direction = rt.new_string(match e.direction {
        Direction::Normal => "normal",
        Direction::Reverse => "reverse",
        Direction::Alternate => "alternate",
        Direction::AlternateReverse => "alternate-reverse",
    });
    let direction = rt.temp_root(direction);
    let fill = rt.new_string(match e.fill {
        FillMode::None => "none",
        FillMode::Forwards => "forwards",
        FillMode::Backwards => "backwards",
        FillMode::Both => "both",
    });
    let fill = rt.temp_root(fill);
    let n = |v: f32| Value::Number(f64::from(v));
    let list = [
        Value::Number(e.id as f64),
        el,
        Value::Bool(e.transition),
        name,
        n(e.delay),
        n(e.duration),
        n(e.iterations),
        direction,
        fill,
        Value::Bool(e.paused_at.is_some()),
        Value::Number(e.time(now)),
        Value::Number(e.end()),
    ];
    let v = rt.new_array(&list);
    rt.temp_root(v)
}

/// `N.cssAnims(id?)`: as animações em curso (ou só a de `id`), uma linha
/// para cada: id, elemento, é transição, nome, atraso, duração, repetições,
/// direção, preenchimento, pausada, `currentTime` e fim.
pub(crate) fn list(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let only = match arg(args, 0) {
        Value::Undefined => None,
        _ => Some(num_arg(rt, args, 0)? as u64),
    };
    let (effects, now) = with(|s| {
        let keep = |e: &&Effect| only.map_or(true, |id| e.id == id);
        let v: Vec<Effect> = s.anims.effects.iter().filter(keep).cloned().collect();
        (v, s.anims.clock())
    });
    let rows: Vec<Value> = effects.iter().map(|e| row(rt, e, now)).collect();
    Ok(rt.new_array(&rows))
}

/// `N.animObject(id)`: a página tem um objeto dela e quer saber do fim.
pub(crate) fn object(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = num_arg(rt, args, 0)? as u64;
    with(|s| {
        let known = s.anims.objects.iter().any(|o| o.id == id);
        let e = s.anims.effects.iter().find(|e| e.id == id).cloned();
        if let (false, Some(last)) = (known, e) {
            s.anims.objects.push(Watched { id, last });
        }
    });
    Ok(Value::Undefined)
}

/// `N.animControl(id, comando, ms?)`.
pub(crate) fn control(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = num_arg(rt, args, 0)? as u64;
    let what = match str_arg(rt, args, 1)?.as_str() {
        "pause" => Control::Pause,
        "play" => Control::Play,
        "cancel" => Control::Cancel,
        "finish" => Control::Finish,
        _ => Control::Seek(num_arg(rt, args, 2)?),
    };
    with(|s| {
        let now = s.anims.clock();
        let Some(e) = s.anims.effects.iter_mut().find(|e| e.id == id) else {
            return;
        };
        let node = e.node;
        // O que a página lê já muda; na tela, no próximo quadro.
        if what == Control::Cancel {
            s.anims.effects.retain(|e| e.id != id);
        } else {
            e.control(what, now);
        }
        s.anims.commands.push((node, id, what));
    });
    Ok(Value::Undefined)
}
