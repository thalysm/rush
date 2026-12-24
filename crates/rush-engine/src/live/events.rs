//! Animações e transições em curso, vistas de fora: o que `getAnimations()`
//! mostra e os eventos (`animationstart`, `transitionend`...). Os eventos
//! saem comparando a fase de cada uma com a da atualização anterior, como
//! mandam o CSS Animations 2 e o CSS Transitions 2.

use std::collections::HashMap;
use std::sync::Arc;

use rush_dom::NodeId;
use rush_style::anim::{Direction, FillMode};

use super::Live;

/// Uma animação ou transição em curso. Tempos em ms da linha do tempo.
#[derive(Clone, Debug, PartialEq)]
pub struct Effect {
    pub id: u64,
    pub node: NodeId,
    pub transition: bool,
    /// `animation-name`, ou as propriedades da transição.
    pub names: Vec<Arc<str>>,
    pub start: f64,
    pub paused_at: Option<f64>,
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
        self.paused_at.unwrap_or(now) - self.start
    }

    /// Fim, contando o atraso, em tempo próprio.
    pub fn end(&self) -> f64 {
        f64::from(self.delay + self.active_duration()).max(0.0)
    }

    /// O que um comando muda (o motor faz o mesmo em [`Live::control`]).
    pub fn control(&mut self, what: Control, now: f64) {
        let end = self.end();
        apply(&mut self.start, &mut self.paused_at, what, end, now);
    }

    fn step(&self, now: f64) -> Step {
        let local = self.time(now) - f64::from(self.delay);
        if local < 0.0 {
            Step::Before
        } else if local >= f64::from(self.active_duration()) {
            Step::After
        } else {
            Step::Active((local / f64::from(self.duration)).floor())
        }
    }

    /// Quando a fase muda de novo, na linha do tempo.
    fn next(&self, now: f64) -> Option<f64> {
        if self.paused_at.is_some() {
            return None;
        }
        let begin = self.start + f64::from(self.delay);
        match self.step(now) {
            Step::Before => Some(begin),
            Step::Active(i) => {
                let turn = begin + (i + 1.0) * f64::from(self.duration);
                Some(turn.min(self.start + self.end()))
            }
            Step::After => None,
        }
    }
}

/// O que fazer com uma animação (`Animation.pause()`...).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Control {
    Pause,
    Play,
    Cancel,
    Finish,
    /// `currentTime = ms`.
    Seek(f64),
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
            if prev.is_none() && e.start < since {
                continue;
            }
            events(e, prev, step, &mut out);
        }
        gone.extend(old.into_values());
        for (e, prev) in &gone {
            // Quem chegou ao fim entre uma vez e outra já saiu da lista.
            if e.step(now) == Step::After {
                events(e, Some(*prev), Step::After, &mut out);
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
    out: &mut Vec<(f64, &'a Effect, Kind, f64)>,
) {
    let begin = e.start + f64::from(e.delay);
    let active = f64::from(e.active_duration());
    // Um atraso negativo começa no meio.
    let skipped = f64::from(-e.delay).clamp(0.0, active);
    if prev.is_none() && e.transition {
        out.push((e.start, e, Kind::Run, skipped));
    }
    let started = !matches!(prev, None | Some(Step::Before));
    match cur {
        Step::Before => {}
        Step::Active(i) => match prev {
            Some(Step::Active(j)) if i != j => {
                let at = i * f64::from(e.duration);
                out.push((begin + at, e, Kind::Iteration, at));
            }
            Some(Step::Active(_)) => {}
            _ => out.push((begin.max(e.start), e, Kind::Start, skipped)),
        },
        Step::After => {
            if !started {
                out.push((begin.max(e.start), e, Kind::Start, skipped));
            }
            if prev != Some(Step::After) {
                out.push((begin + active, e, Kind::End, active));
            }
        }
    }
}

impl Live {
    /// As animações e transições em curso, na ordem de `getAnimations()`.
    pub fn effects(&self) -> Vec<Effect> {
        let mut out = Vec::new();
        for (&node, st) in &self.state {
            let Some(base) = self.base.get(node) else {
                continue;
            };
            if base.display == rush_style::Display::None {
                continue;
            }
            for t in &st.trans {
                out.push(Effect {
                    id: t.id,
                    node,
                    transition: true,
                    names: t.css_names().into_iter().map(Arc::from).collect(),
                    start: t.start,
                    paused_at: t.paused_at,
                    delay: t.delay,
                    duration: t.duration,
                    iterations: 1.0,
                    direction: Direction::Normal,
                    fill: FillMode::Backwards,
                });
            }
            let specs = base.animation.as_ref().map(|a| a.specs());
            for r in st.anims.iter().filter(|r| !r.cancelled) {
                let spec = specs
                    .iter()
                    .flatten()
                    .find(|(i, s, _)| *i == r.index && s.name == r.name);
                let Some((_, spec, _)) = spec else { continue };
                out.push(Effect {
                    id: r.id,
                    node,
                    transition: false,
                    names: vec![r.name.clone()],
                    start: r.start,
                    paused_at: r.paused_at,
                    delay: spec.delay,
                    duration: spec.duration,
                    iterations: spec.iterations,
                    direction: spec.direction,
                    fill: spec.fill,
                });
            }
        }
        out.sort_by_key(|e| (!e.transition, e.node, e.id));
        out
    }

    /// Obedece a um `Animation` do CSS. Vale do próximo quadro em diante.
    pub fn control(&mut self, node: NodeId, id: u64, what: Control, now: f64) {
        let end = self
            .effects()
            .into_iter()
            .find(|e| e.id == id)
            .map_or(0.0, |e| e.end());
        let Some(st) = self.state.get_mut(&node) else {
            return;
        };
        if let Some(i) = st.trans.iter().position(|t| t.id == id) {
            if what == Control::Cancel {
                st.trans.remove(i);
            } else {
                let t = &mut st.trans[i];
                apply(&mut t.start, &mut t.paused_at, what, end, now);
            }
        } else if let Some(r) = st.anims.iter_mut().find(|r| r.id == id) {
            r.cancelled |= what == Control::Cancel;
            apply(&mut r.start, &mut r.paused_at, what, end, now);
            // Daqui em diante manda o script, não o `animation-play-state`.
            r.scripted |= matches!(what, Control::Pause | Control::Play | Control::Finish);
        } else {
            return;
        }
        self.stale = true;
    }
}

fn apply(start: &mut f64, paused_at: &mut Option<f64>, what: Control, end: f64, now: f64) {
    match what {
        Control::Pause => *paused_at = paused_at.or(Some(now)),
        Control::Play => {
            if let Some(p) = paused_at.take() {
                *start += now - p;
            }
            // Já tinha acabado: recomeça.
            if now - *start >= end {
                *start = now;
            }
        }
        Control::Finish => {
            *paused_at = None;
            if end.is_finite() {
                *start = now - end;
            }
        }
        Control::Seek(t) => *start = paused_at.unwrap_or(now) - t,
        Control::Cancel => {}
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
            start,
            paused_at: None,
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
