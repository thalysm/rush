//! Animações e transições em curso, vistas de fora: o que `getAnimations()`
//! mostra e os eventos (`animationstart`, `transitionend`...). Os eventos
//! saem comparando a fase de cada uma com a da atualização anterior, como
//! mandam o CSS Animations 2 e o CSS Transitions 2.

use std::collections::HashMap;
use std::sync::Arc;

use rush_dom::NodeId;
use rush_style::anim::{AnimationSpec, Direction, FillMode};
use rush_style::tracks::{Clock, Tracks};

use super::Live;

/// Uma animação ou transição em curso. Tempos em ms da linha do tempo.
#[derive(Clone, Debug, PartialEq)]
pub struct Effect {
    pub id: u64,
    pub node: NodeId,
    pub transition: bool,
    /// `animation-name`, ou as propriedades da transição.
    pub names: Vec<Arc<str>>,
    pub clock: Clock,
    pub delay: f32,
    pub duration: f32,
    pub iterations: f32,
    pub direction: Direction,
    pub fill: FillMode,
}

impl Effect {
    pub fn active_duration(&self) -> f32 {
        if self.duration <= 0.0 || self.iterations <= 0.0 {
            0.0
        } else {
            self.duration * self.iterations
        }
    }

    /// `currentTime` em `now`.
    pub fn time(&self, now: f64) -> f64 {
        self.clock.time(now)
    }

    /// Fim, contando o atraso, em tempo próprio.
    pub fn end(&self) -> f64 {
        f64::from(self.delay + self.active_duration()).max(0.0)
    }

    fn step(&self, now: f64) -> Step {
        let local = self.time(now) - f64::from(self.delay);
        let back = self.clock.rate < 0.0;
        if local < 0.0 || back && local == 0.0 {
            Step::Before
        } else if local >= f64::from(self.active_duration()) {
            Step::After
        } else {
            Step::Active((local / f64::from(self.duration)).floor())
        }
    }

    /// Quando a fase muda de novo, na linha do tempo.
    fn next(&self, now: f64) -> Option<f64> {
        let (delay, duration) = (f64::from(self.delay), f64::from(self.duration));
        let back = self.clock.rate < 0.0;
        let turn = match self.step(now) {
            Step::Before if back => return None,
            Step::Before => delay,
            Step::Active(i) if back => delay + i * duration,
            Step::Active(i) => (delay + (i + 1.0) * duration).min(self.end()),
            Step::After if back => self.end(),
            Step::After => return None,
        };
        Some(self.clock.when(turn)).filter(|t| t.is_finite())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Before,
    /// Em que repetição está.
    Active(f64),
    After,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Run,
    Start,
    Iteration,
    End,
    Cancel,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AnimEvent {
    pub node: NodeId,
    pub transition: bool,
    pub kind: Kind,
    pub name: Arc<str>,
    /// `elapsedTime`, em segundos.
    pub elapsed: f64,
}

impl AnimEvent {
    pub fn type_name(&self) -> &'static str {
        match (self.transition, self.kind) {
            (true, Kind::Run) => "transitionrun",
            (true, Kind::End) => "transitionend",
            (true, Kind::Cancel) => "transitioncancel",
            (true, _) => "transitionstart",
            (false, Kind::Iteration) => "animationiteration",
            (false, Kind::End) => "animationend",
            (false, Kind::Cancel) => "animationcancel",
            (false, _) => "animationstart",
        }
    }
}

/// Quem quer saber de quê, e desde quando: o que já corria antes de haver
/// quem ouvisse não conta que começou.
#[derive(Clone, Copy, Debug, Default)]
pub struct Interest {
    pub transitions: Option<f64>,
    pub animations: Option<f64>,
}

/// As fases na última atualização.
#[derive(Default)]
pub struct Watch {
    seen: HashMap<u64, (Effect, Step)>,
}

impl Watch {
    /// Os eventos desde a última vez, na ordem em que devem sair.
    pub fn update(&mut self, effects: &[Effect], now: f64, want: Interest) -> Vec<AnimEvent> {
        // Instante de cada evento: é por ele que se ordena.
        let mut out: Vec<(f64, &Effect, Kind, f64)> = Vec::new();
        let mut old = std::mem::take(&mut self.seen);
        let mut gone = Vec::new();
        for e in effects {
            let since = match e.transition {
                true => want.transitions,
                false => want.animations,
            };
            let Some(since) = since else { continue };
            let step = e.step(now);
            let prev = old.remove(&e.id).map(|(_, s)| s);
            self.seen.insert(e.id, (e.clone(), step));
            if prev.is_none() && e.clock.start.is_some_and(|s| s < since) {
                continue;
            }
            events(e, prev, step, now, &mut out);
        }
        gone.extend(old.into_values());
        for (e, prev) in &gone {
            // Quem chegou ao fim entre uma vez e outra já saiu da lista.
            if e.step(now) == Step::After {
                events(e, Some(*prev), Step::After, now, &mut out);
            } else {
                let at = (e.time(now) - f64::from(e.delay)).max(0.0);
                out.push((f64::NEG_INFINITY, e, Kind::Cancel, at));
            }
        }
        out.sort_by(|a, b| {
            a.0.total_cmp(&b.0)
                .then(a.1.node.cmp(&b.1.node))
                .then(b.1.transition.cmp(&a.1.transition))
                .then(a.1.id.cmp(&b.1.id))
        });
        let mut list = Vec::with_capacity(out.len());
        for (_, e, kind, elapsed) in out {
            for name in &e.names {
                list.push(AnimEvent {
                    node: e.node,
                    transition: e.transition,
                    kind,
                    name: name.clone(),
                    elapsed: elapsed / 1000.0,
                });
            }
        }
        list
    }

    /// Quando há eventos a dar, se nada mudar antes.
    pub fn next(&self, now: f64) -> Option<f64> {
        self.seen
            .values()
            .filter_map(|(e, _)| e.next(now))
            .min_by(f64::total_cmp)
    }
}

/// De `prev` (`None`: acabou de aparecer) para `cur`.
fn events<'a>(
    e: &'a Effect,
    prev: Option<Step>,
    cur: Step,
    now: f64,
    out: &mut Vec<(f64, &'a Effect, Kind, f64)>,
) {
    let delay = f64::from(e.delay);
    let active = f64::from(e.active_duration());
    // Instante em que a faixa passou por `t` (parada, vale agora).
    let at = |t: f64| {
        Some(e.clock.when(t))
            .filter(|t| t.is_finite())
            .unwrap_or(now)
    };
    // Um atraso negativo começa no meio.
    let skipped = (-delay).clamp(0.0, active);
    let first = at(delay.max(0.0));
    if prev.is_none() && e.transition {
        out.push((at(0.0), e, Kind::Run, skipped));
    }
    let prev = prev.unwrap_or(Step::Before);
    let mut push = |t: f64, kind, elapsed| out.push((t, e, kind, elapsed));
    match (prev, cur) {
        (Step::Active(i), Step::Active(j)) if i != j => {
            let turn = i.max(j) * f64::from(e.duration);
            push(at(delay + turn), Kind::Iteration, turn);
        }
        (Step::Before, Step::Active(_)) => push(first, Kind::Start, skipped),
        (Step::Before, Step::After) => {
            push(first, Kind::Start, skipped);
            push(at(delay + active), Kind::End, active);
        }
        (Step::Active(_), Step::After) => push(at(delay + active), Kind::End, active),
        // Andando para trás.
        (Step::After, Step::Active(_)) => push(at(delay + active), Kind::Start, active),
        (Step::After, Step::Before) => {
            push(at(delay + active), Kind::Start, active);
            push(at(delay), Kind::End, 0.0);
        }
        (Step::Active(_), Step::Before) => push(at(delay), Kind::End, 0.0),
        _ => {}
    }
}

/// As transições e as animações do CSS de `node`.
pub fn effects_of(node: NodeId, tracks: &Tracks, out: &mut Vec<Effect>) {
    for t in &tracks.trans {
        out.push(Effect {
            id: t.id,
            node,
            transition: true,
            names: t.css_names().into_iter().map(Arc::from).collect(),
            clock: t.clock,
            delay: t.delay,
            duration: t.duration,
            iterations: 1.0,
            direction: Direction::Normal,
            fill: FillMode::Backwards,
        });
    }
    for r in tracks.anims.iter().filter(|r| !r.cancelled) {
        let AnimationSpec {
            delay,
            duration,
            iterations,
            direction,
            fill,
            ..
        } = r.spec;
        out.push(Effect {
            id: r.id,
            node,
            transition: false,
            names: vec![r.spec.name.clone()],
            clock: r.clock,
            delay,
            duration,
            iterations,
            direction,
            fill,
        });
    }
}

impl Live {
    /// As animações e transições em curso, na ordem de `getAnimations()`.
    pub fn effects(&self) -> Vec<Effect> {
        let mut out = Vec::new();
        for (&node, st) in &self.state {
            effects_of(node, &st.tracks, &mut out);
        }
        out.sort_by_key(|e| (!e.transition, e.node, e.id));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn effect(id: u64, transition: bool, start: f64) -> Effect {
        Effect {
            id,
            node: NodeId(id as u32),
            transition,
            names: vec![Arc::from("x")],
            clock: Clock::at(start),
            delay: 20.0,
            duration: 100.0,
            iterations: if transition { 1.0 } else { 2.0 },
            direction: Direction::Normal,
            fill: FillMode::None,
        }
    }

    const ALL: Interest = Interest {
        transitions: Some(0.0),
        animations: Some(0.0),
    };

    fn step(w: &mut Watch, list: &[Effect], now: f64) -> String {
        let line = |e: AnimEvent| format!("{}{}@{}", e.type_name(), e.node.0, e.elapsed);
        let v: Vec<_> = w.update(list, now, ALL).into_iter().map(line).collect();
        v.join(" ")
    }

    #[test]
    fn events_follow_the_phases() {
        let mut w = Watch::default();
        let list = [effect(1, true, 0.0), effect(2, false, 0.0)];
        assert_eq!(step(&mut w, &list, 0.0), "transitionrun1@0");
        assert_eq!(w.next(0.0), Some(20.0));
        assert_eq!(
            step(&mut w, &list, 30.0),
            "transitionstart1@0 animationstart2@0"
        );
        assert_eq!(step(&mut w, &list, 60.0), "");
        assert_eq!(
            step(&mut w, &list, 130.0),
            "transitionend1@0.1 animationiteration2@0.1"
        );
        // A transição já saiu da lista; a animação some antes do fim.
        assert_eq!(step(&mut w, &list[1..], 140.0), "");
        assert_eq!(step(&mut w, &[], 150.0), "animationcancel2@0.13");
    }

    #[test]
    fn whole_life_between_two_updates() {
        let mut w = Watch::default();
        assert_eq!(
            step(&mut w, &[effect(2, false, 0.0)], 500.0),
            "animationstart2@0 animationend2@0.2"
        );
        let t = effect(1, true, 500.0);
        assert_eq!(step(&mut w, &[t], 510.0), "transitionrun1@0");
        // Terminou e saiu da lista antes de alguém ver.
        assert_eq!(
            step(&mut w, &[], 900.0),
            "transitionstart1@0 transitionend1@0.1"
        );
    }

    #[test]
    fn what_ran_before_anyone_listened_only_ends() {
        let mut w = Watch::default();
        let late = Interest {
            transitions: Some(50.0),
            animations: None,
        };
        let list = [effect(1, true, 0.0), effect(2, false, 60.0)];
        assert!(w.update(&list, 60.0, late).is_empty());
        let got = w.update(&list, 200.0, late);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].type_name(), "transitionend");
    }
}
