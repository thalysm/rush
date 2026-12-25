//! Animações e transições vistas pela página: os eventos (`transitionend`,
//! `animationstart`...) e o que está por trás de `Animation` (anims.js).
//! Quem as faz andar é o motor (`rush_engine::live`); aqui fica uma cópia
//! das faixas dele, em que o script mexe na hora, e que o motor adota antes
//! do próximo quadro ([`crate::WebRuntime::sync_tracks`]).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use rush_css::Value as Css;
use rush_dom::{NodeId, NodeMap};
use rush_engine::live::{effects_of, AnimEvent, Effect, Interest, Live, Touched};
use rush_js::{Runtime, Value};
use rush_style::anim::{self, AnimValue, AnimationSpec, Direction, FillMode, Prop, Timing};
use rush_style::part;
use rush_style::registered::{Animated, VarId};
use rush_style::tracks::{Clock, Composite, Frame, Scripted, Tracks};
use rush_style::ComputedStyle;

use crate::dom::{arg, call_hook, js_str, num_arg, str_arg, to_str, R};
use crate::state::{with, State, Task};
use crate::wrap::node_of;

/// Uma animação de que a página tem um objeto: ela avisa quando o relógio
/// muda por fora, quando some e quando chega em `at`.
struct Watched {
    clock: Option<Clock>,
    at: f64,
}

/// O estilo antes e depois do que a página recalculou.
type Seen = (Arc<ComputedStyle>, Arc<ComputedStyle>);

/// Os quadros-chave de `element.animate()` como a página os deu, para
/// refazer quando o estilo do elemento muda (`em`, `var()`).
struct Source {
    node: NodeId,
    frames: Vec<SourceFrame>,
}

struct SourceFrame {
    offset: f32,
    timing: Timing,
    composite: Composite,
    /// (propriedade, valor).
    decls: Vec<(String, Vec<Css>)>,
}

#[derive(Default)]
pub(crate) struct Anims {
    /// Desde quando há quem ouça cada família de eventos.
    transitions: Option<Instant>,
    animations: Option<Instant>,
    /// Quem anda com as faixas agora é um motor de fora.
    embedded: bool,
    /// Já houve um: o tempo é o dele.
    timed: bool,
    /// Agora, na linha do tempo do motor. Não anda durante um script.
    now: f64,
    /// Relógio da página menos o do motor.
    offset: f64,
    version: Option<(u64, u64)>,
    pub tracks: NodeMap<Tracks>,
    touched: NodeMap<Option<Seen>>,
    /// O último estilo, na tela, de quem tem transições ou animações.
    rendered: NodeMap<Arc<ComputedStyle>>,
    /// Quem já entrou em cena com o `@starting-style` dele.
    entered: rush_dom::NodeSet,
    sources: HashMap<u64, Source>,
    watched: HashMap<u64, Watched>,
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

    /// O que a página quer ouvir; `None`: nada.
    pub fn interest(&self, now: f64) -> Option<Interest> {
        let at = |t: Option<Instant>| t.map(|t| now - t.elapsed().as_secs_f64() * 1000.0);
        let want = Interest {
            transitions: at(self.transitions),
            animations: at(self.animations),
        };
        (want.transitions.is_some() || want.animations.is_some()).then_some(want)
    }

    /// Quando o próximo objeto tem o que avisar, na linha do tempo do motor.
    /// Quem espera o relógio começar a andar já tem.
    pub fn next_due(&self) -> Option<f64> {
        let waits = |c: &Option<Clock>| c.is_some_and(|c| c.pending);
        let at = self.watched.values().map(|w| match waits(&w.clock) {
            true => self.now,
            false => w.at,
        });
        at.min_by(f64::total_cmp).filter(|t| t.is_finite())
    }

    /// O mesmo sem motor de fora, no relógio da página.
    pub fn alone_due(&self) -> Option<f64> {
        let at = self.next_due().filter(|_| !self.embedded)?;
        Some(at + self.offset)
    }

    /// Relógio de uma faixa que começa agora.
    fn fresh(&self) -> Clock {
        match self.embedded {
            true => Clock::waiting(),
            false => Clock::at(self.now),
        }
    }

    fn home(&self, id: u64) -> Option<NodeId> {
        let mut all = self.tracks.iter();
        let has = |t: &Tracks| {
            t.trans.iter().any(|t| t.id == id)
                || t.anims.iter().any(|r| r.id == id && !r.cancelled)
                || t.scripts.iter().any(|s| s.id == id)
        };
        all.find(|(_, t)| has(t)).map(|(n, _)| *n)
    }

    fn clock(&self, id: u64) -> Option<Clock> {
        let n = self.home(id)?;
        self.tracks.get(&n)?.clone().clock_mut(id).copied()
    }

    /// Os valores de `n` agora.
    pub fn shown(
        &self,
        n: NodeId,
        base: &ComputedStyle,
        bx: (f32, f32),
    ) -> Vec<(Prop, anim::AnimValue)> {
        match self.tracks.get(&n) {
            Some(t) => t.sampled(base, self.now, bx),
            None => Vec::new(),
        }
    }

    /// Avisa quem tem objeto: o relógio mudou, a faixa sumiu ou é hora.
    fn check(&mut self, tasks: &mut std::collections::VecDeque<Task>) {
        if self.watched.is_empty() {
            return;
        }
        let mut ids: Vec<(f64, u64)> = self.watched.iter().map(|(&id, w)| (w.at, id)).collect();
        ids.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        for (_, id) in ids {
            let clock = self.clock(id);
            let now = self.now;
            let Some(w) = self.watched.get_mut(&id) else {
                continue;
            };
            if w.clock != clock || w.at <= now {
                w.clock = clock;
                w.at = f64::INFINITY;
                tasks.push_back(Task::AnimDue(id));
            }
        }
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

// ------------------------------------------------------------- com o motor

/// Leva ao motor o que a página fez com as faixas.
pub(crate) fn give(s: &mut State, live: &mut Live, now: f64) -> bool {
    if s.anims.touched.is_empty() {
        return false;
    }
    let touched = std::mem::take(&mut s.anims.touched);
    let list = touched.into_iter().map(|(node, seen)| Touched {
        node,
        tracks: s.anims.tracks.get(&node).cloned().unwrap_or_default(),
        entered: s.anims.entered.contains(&node),
        seen,
    });
    live.adopt(list.collect(), now);
    true
}

/// Põe a cópia da página em dia com o motor (`now`: a hora dele).
pub(crate) fn sync(s: &mut State, live: &mut Live, now: f64) {
    s.anims.embedded = true;
    if !std::mem::replace(&mut s.anims.timed, true) {
        let offset = s.now() - now;
        // As faixas de antes contavam pelo relógio da página.
        for c in s.anims.tracks.values_mut().flat_map(Tracks::clocks_mut) {
            c.start = c.start.map(|t| t - offset);
        }
        for w in s.anims.watched.values_mut() {
            w.at -= offset;
        }
        s.anims.offset = offset;
    }
    let serial = |v: (u64, u64)| v.0;
    if s.anims.version.map(serial) != Some(serial(live.tracks_version())) {
        // O motor é outro: o que corria no anterior segue nele.
        s.anims.touched.clear();
        live.resume_tracks(&s.anims.tracks, &s.anims.entered);
    }
    give(s, live, now);
    s.anims.now = now;
    for (n, style) in live.take_restyled() {
        s.anims.rendered.insert(n, style);
    }
    if s.anims.version != Some(live.tracks_version()) {
        s.anims.version = Some(live.tracks_version());
        s.anims.tracks = live.tracks();
        s.anims.entered.clone_from(live.entered());
    }
    custom(s);
    s.anims.check(&mut s.tasks);
    crate::geom::set_moves(s, live.moves(now));
}

/// O motor de fora se foi (aba escondida): a página anda sozinha até haver
/// outro.
pub(crate) fn engine_gone(s: &mut State) {
    s.anims.embedded = false;
}

/// O que está em curso, para os eventos.
pub(crate) fn effects(s: &State) -> Vec<Effect> {
    let mut out = Vec::new();
    for (&n, t) in &s.anims.tracks {
        effects_of(n, t, &mut out);
    }
    out.sort_by_key(|e| (!e.transition, e.node, e.id));
    out
}

/// Sem motor de fora, o tempo e as faixas andam com o relógio da página.
pub(crate) fn alone(s: &mut State) {
    if s.anims.embedded || s.anims.tracks.is_empty() && s.anims.watched.is_empty() {
        return;
    }
    let now = s.now() - s.anims.offset;
    s.anims.now = now;
    s.anims.touched.clear();
    s.anims.tracks.retain(|_, t| {
        t.begin(now);
        t.trans.retain(|t| !t.finished(now));
        !t.is_empty()
    });
    custom(s);
    s.anims.check(&mut s.tasks);
}

/// Põe em dia as propriedades personalizadas animadas: quem as usa só vê o
/// valor pela cascata, na próxima leitura de estilos.
fn custom(s: &mut State) {
    let own = |p: Prop| matches!(p, Prop::Var(_));
    let mut next = Animated::default();
    for (&n, t) in s.anims.tracks.iter().filter(|(_, t)| t.props().any(own)) {
        let Some(base) = s.styles().and_then(|x| x.get(n)) else {
            continue;
        };
        let vals = t.sampled(base, s.anims.now, (0.0, 0.0)).into_iter();
        let vals = vals.filter_map(|(p, v)| match (p, v) {
            (Prop::Var(id), AnimValue::Tokens(Some(v))) => Some((id, v)),
            _ => None,
        });
        next.insert(n, vals.collect());
    }
    if *s.animated_vars != next {
        s.animated_vars = Arc::new(next);
    }
}

/// Entrega um evento.
pub(crate) fn fire(rt: &mut Runtime, e: &AnimEvent) {
    let node = part::owner(e.node);
    if !with(|s| node.index() < s.doc.len() && s.doc.is_connected(node)) {
        return;
    }
    let el = crate::wrap::wrap(rt, node);
    let kind = rt.new_string(e.type_name());
    let kind = rt.temp_root(kind);
    let name = rt.new_string(&e.name);
    let name = rt.temp_root(name);
    // Os tempos são `f32` no motor: sem o ruído da conversão.
    let elapsed = (e.elapsed * 1e6).round() / 1e6;
    let pseudo = rt.new_string(part::name(e.node));
    let pseudo = rt.temp_root(pseudo);
    let row = [el, kind, name, Value::Number(elapsed), pseudo];
    call_hook(rt, "animEvent", &row);
}

/// O objeto da animação `id` tem o que rever.
pub(crate) fn due(rt: &mut Runtime, id: u64) {
    call_hook(rt, "animDue", &[Value::Number(id as f64)]);
}

// ----------------------------------------------- mudanças de estilo na página

/// A página recalculou estilos (uma leitura de `offsetWidth`): o que mudou
/// (com o estilo de antes) começa transições e animações agora, como em
/// todo navegador, e não no próximo quadro.
pub(crate) fn restyled(
    s: &mut State,
    changed: Vec<(NodeId, Arc<ComputedStyle>)>,
    checked: &[NodeId],
) {
    let Some(styles) = s.styles() else { return };
    let any = !s.anims.tracks.is_empty()
        || changed.iter().any(|(_, old)| animates(old))
        || checked.iter().any(|n| styles.get(*n).is_some_and(animates));
    if !any {
        return;
    }
    let styles = styles.clone();
    let fresh = s.anims.fresh();
    let now = match s.anims.embedded {
        true => s.anims.now,
        false => s.now() - s.anims.offset,
    };
    s.anims.now = now;
    let tracks = &s.anims.tracks;
    let kept = |n: &NodeId| tracks.contains_key(n) || styles.get(*n).is_some_and(animates);
    s.anims.rendered.retain(|n, _| kept(n));
    for (n, old) in &changed {
        let Some(new) = styles.shared(*n) else {
            continue;
        };
        for w in part::ALL {
            let part = part::of(*n, w);
            let (a, b) = (part_of(old, w), part_of(&new, w));
            match (a, b) {
                (Some(a), Some(b)) if a != b => {
                    change(s, part, &Arc::new(a.clone()), Arc::new(b.clone()), fresh);
                }
                (Some(_), None) => gone(s, part),
                _ => {}
            }
        }
        change(s, *n, old, new, fresh);
    }
    if s.anims.sources.is_empty() && !checked.iter().any(|n| styles.get(*n).is_some_and(animates)) {
        return;
    }
    // Elementos novos já entram animando.
    for &n in checked {
        let Some(new) = styles.shared(n) else {
            continue;
        };
        let old = changed.iter().find(|(c, _)| *c == n).map(|(_, old)| old);
        for (part, new) in part::list(n, &new) {
            let which = part::split(part).map_or(0, |p| p.1);
            let had = old.filter(|o| o.display != rush_style::Display::None);
            if had.and_then(|o| part_of(o, which)).is_none() {
                enter(s, part, new, now, fresh);
            }
        }
        if old.map_or(true, |o| o.display == rush_style::Display::None) {
            enter(s, n, &new, now, fresh);
        }
        if resolve_again(s, n) {
            touch(s, n, &Tracks::default());
        }
    }
}

fn part_of(s: &ComputedStyle, which: u32) -> Option<&ComputedStyle> {
    s.pseudo.as_deref()?.part(which)
}

/// O elemento (ou um pseudo-elemento dele) tem transições ou animações?
fn animates(s: &ComputedStyle) -> bool {
    let own = |c: &ComputedStyle| c.transition.is_some() || c.animation.is_some();
    own(s)
        || s.pseudo
            .as_deref()
            .is_some_and(|p| part::ALL.iter().any(|w| p.part(*w).is_some_and(own)))
}

/// O estilo de `n` passou de `old` para `new`.
fn change(
    s: &mut State,
    n: NodeId,
    old: &Arc<ComputedStyle>,
    new: Arc<ComputedStyle>,
    fresh: Clock,
) {
    let moves = |c: &ComputedStyle| c.transition.is_some() || c.animation.is_some();
    let tracked = s.anims.tracks.contains_key(&n);
    if !(tracked || moves(old) || moves(&new)) {
        return;
    }
    // Quem está na tela pode ter mudado sem a página recalcular nada: das
    // propriedades que mudaram agora, o valor de antes é o de lá.
    let mut before = (*new).clone();
    let shown = s.anims.rendered.get(&n).unwrap_or(old);
    rush_style::tracks::carry(&mut before, shown, old, &new);
    before.display = shown.display;
    let bx = crate::geom::raw_size(s, n);
    let now = s.anims.now;
    let t = s.anims.tracks.entry(n).or_default();
    if before.display == rush_style::Display::None && !t.leaving(now) {
        s.anims.entered.remove(&n);
    }
    let kept = t.clone();
    t.restyled(&before, &new, now, fresh, bx);
    let same = *t == kept;
    if t.is_empty() {
        s.anims.tracks.remove(&n);
    }
    s.anims.rendered.insert(n, new.clone());
    let remade = resolve_again(s, n);
    if !same || remade {
        touch(s, n, &kept);
    }
    // A página já viu este estilo: a próxima mudança parte dele.
    let seen = s.anims.touched.entry(n).or_default();
    let first = seen.take().map_or_else(|| old.clone(), |(first, _)| first);
    *seen = Some((first, new));
}

/// `n` acaba de aparecer com o estilo `new`.
fn enter(s: &mut State, n: NodeId, new: &ComputedStyle, now: f64, fresh: Clock) {
    let first = new.ext().starting.is_some();
    if new.animation.is_none() && !first || concealed(s, n) {
        return;
    }
    let mut t = s.anims.tracks.get(&n).cloned().unwrap_or_default();
    let bx = crate::geom::raw_size(s, n);
    let came = first && s.anims.entered.insert(n) && t.enter(new, now, fresh, bx);
    if t.sync_css(new, now, fresh) || came {
        let kept = s.anims.tracks.insert(n, t).unwrap_or_default();
        touch(s, n, &kept);
    }
}

/// `n`, ou alguém em volta, está com `display: none`?
fn concealed(s: &State, n: NodeId) -> bool {
    let Some(styles) = s.styles() else {
        return true;
    };
    let mut cur = Some(part::owner(n));
    while let Some(p) = cur {
        if styles
            .get(p)
            .is_some_and(|c| c.display == rush_style::Display::None)
        {
            return true;
        }
        cur = s.doc.flat_parent(p);
    }
    false
}

/// O pseudo-elemento `n` deixou de existir.
fn gone(s: &mut State, n: NodeId) {
    s.anims.rendered.remove(&n);
    if let Some(kept) = s.anims.tracks.remove(&n) {
        touch(s, n, &kept);
    }
}

/// As faixas de `n` mudaram (`before`: como eram): o motor fica sabendo, e
/// as caixas também, se a mudança as move.
fn touch(s: &mut State, n: NodeId, before: &Tracks) {
    s.anims.touched.entry(n).or_default();
    let mut props: Vec<Prop> = before.props().collect();
    props.extend(s.anims.tracks.get(&n).into_iter().flat_map(Tracks::props));
    crate::geom::tracks_changed(s, n, &props);
    if props.iter().any(|p| matches!(p, Prop::Var(_))) {
        custom(s);
    }
}

// ------------------------------------------------------- `element.animate()`

/// O elemento ou pseudo-elemento de `n`.
pub(crate) fn target(n: NodeId) -> crate::resolved::Target {
    use rush_css::PseudoElement::{After, Backdrop, Before};
    crate::resolved::Target {
        id: part::owner(n),
        pseudo: part::split(n).map(|(_, which)| match which {
            part::BEFORE => Before,
            part::AFTER => After,
            _ => Backdrop,
        }),
    }
}

/// O caminho de volta: como as faixas conhecem `t`.
pub(crate) fn key(t: crate::resolved::Target) -> Option<NodeId> {
    use rush_css::PseudoElement::{After, Backdrop, Before};
    Some(match t.pseudo {
        None => t.id,
        Some(Before) => part::of(t.id, part::BEFORE),
        Some(After) => part::of(t.id, part::AFTER),
        Some(Backdrop) => part::of(t.id, part::BACKDROP),
        Some(_) => return None,
    })
}

/// Resolve os quadros de `src` com o estilo de agora do elemento.
fn resolve(s: &mut State, src: &Source) -> Vec<(Prop, Vec<Frame>)> {
    let ctx = crate::computed::context(s);
    let target = target(src.node);
    let vars = |v: &Css| matches!(v, Css::Func(..));
    let mut out: Vec<(Prop, Vec<Frame>)> = Vec::new();
    let base = s.styles().and_then(|x| x.shared(src.node));
    let base = base.unwrap_or_else(|| Arc::new(ComputedStyle::initial()));
    let parent = match target.pseudo {
        Some(_) => Some(target.id),
        None => s.doc.flat_parent(target.id),
    };
    let parent = parent.and_then(|p| s.styles()?.shared(p));
    let root = s.doc.document_element();
    let root_font = root
        .and_then(|r| Some(s.styles()?.get(r)?.font_size))
        .unwrap_or(16.0);
    for f in &src.frames {
        for (name, vals) in &f.decls {
            let text;
            let vals = if vals.iter().any(vars) {
                match crate::resolved::substitute(s, target, vals, 0) {
                    Some(v) => {
                        text = v;
                        &text
                    }
                    None => continue,
                }
            } else {
                vals
            };
            let got = if name.starts_with("--") {
                let v = crate::resolved::typed(s, target, name, vals.to_vec());
                let one = VarId::of(name).zip(v);
                one.map(|(id, v)| (Prop::Var(id), AnimValue::Tokens(Some(v.into()))))
                    .into_iter()
                    .collect()
            } else {
                let styles = (&*base, parent.as_deref());
                anim::frame_values(&s.doc, target.id, styles, root_font, &ctx, (name, vals))
            };
            for (prop, value) in got {
                let list = match out.iter().position(|(p, _)| *p == prop) {
                    Some(i) => &mut out[i].1,
                    None => {
                        out.push((prop, Vec::new()));
                        &mut out.last_mut().expect("acabou de entrar").1
                    }
                };
                list.push(Frame {
                    offset: f.offset,
                    value: Some(value),
                    timing: f.timing.clone(),
                    composite: f.composite,
                });
            }
        }
    }
    // Sem 0% ou 100%, vale o valor do próprio elemento.
    let edge = |offset| Frame {
        offset,
        value: None,
        timing: Timing::Linear,
        composite: Composite::Replace,
    };
    for (_, frames) in &mut out {
        if frames.first().map_or(true, |f| f.offset > 0.0) {
            frames.insert(0, edge(0.0));
        }
        if frames.last().map_or(true, |f| f.offset < 1.0) {
            frames.push(edge(1.0));
        }
    }
    out
}

/// O estilo de `n` mudou: os quadros do script podem valer outra coisa.
fn resolve_again(s: &mut State, n: NodeId) -> bool {
    if s.anims.sources.is_empty() {
        return false;
    }
    let mut ids = Vec::new();
    if let Some(t) = s.anims.tracks.get(&n) {
        ids.extend(t.scripts.iter().map(|x| x.id));
    }
    let mut changed = false;
    for id in ids {
        let Some(src) = s.anims.sources.remove(&id) else {
            continue;
        };
        let props = resolve(s, &src);
        s.anims.sources.insert(id, src);
        let t = s.anims.tracks.get_mut(&n);
        let Some(x) = t.and_then(|t| t.scripts.iter_mut().find(|x| x.id == id)) else {
            continue;
        };
        if x.props != props {
            x.props = props;
            changed = true;
        }
    }
    changed
}

// ------------------------------------------------------- funções do prelúdio

/// `N.watchAnim(bits)`.
pub(crate) fn watch(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let bits = num_arg(rt, args, 0)? as u8;
    with(|s| s.anims.watch(bits));
    Ok(Value::Undefined)
}

fn id_arg(rt: &mut Runtime, args: &[Value]) -> Result<u64, Value> {
    Ok(num_arg(rt, args, 0)? as u64)
}

/// `N.animNow()`: `document.timeline.currentTime`.
pub(crate) fn now(_: &mut Runtime, _: Value, _: &[Value]) -> R {
    Ok(Value::Number(with(|s| {
        if !s.anims.embedded {
            s.anims.now = s.now() - s.anims.offset;
        }
        s.anims.now + s.anims.offset
    })))
}

/// `N.animId()`: um número para uma animação nova.
pub(crate) fn new_id(_: &mut Runtime, _: Value, _: &[Value]) -> R {
    Ok(Value::Number(anim::next_id() as f64))
}

/// `N.animEasing(texto, p)`: a função de tempo em `p`; `null`: não é uma.
pub(crate) fn easing(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let text = str_arg(rt, args, 0)?;
    let p = num_arg(rt, args, 1)?;
    Ok(match timing(&text) {
        // `linear` sem passar por `f32`.
        Some(Timing::Linear) => Value::Number(p),
        Some(t) => Value::Number(f64::from(t.eval(p as f32))),
        None => Value::Null,
    })
}

fn timing(text: &str) -> Option<Timing> {
    match rush_css::parse_value(text).as_slice() {
        [v] => Timing::parse(v),
        _ => None,
    }
}

/// `N.cssAnims()`: `[id, elemento, é transição, nome, pseudo-elemento]` de cada animação e
/// transição do CSS, na ordem de `getAnimations()`.
pub(crate) fn list(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    let all = with(|s| {
        // Uma classe trocada agora já pode ter começado alguma.
        crate::computed::ensure_styles(s);
        effects(s)
    });
    let rows: Vec<Value> = all
        .iter()
        .map(|e| {
            let el = crate::wrap::wrap(rt, part::owner(e.node));
            let name = rt.new_string(e.names.first().map_or("", |n| n));
            let name = rt.temp_root(name);
            let id = Value::Number(e.id as f64);
            let pseudo = rt.new_string(part::name(e.node));
            let pseudo = rt.temp_root(pseudo);
            let v = rt.new_array(&[id, el, Value::Bool(e.transition), name, pseudo]);
            rt.temp_root(v)
        })
        .collect();
    Ok(rt.new_array(&rows))
}

/// `N.animTiming(id)`: atraso, duração, repetições, direção, preenchimento e
/// função de tempo de uma animação do CSS, ou `null` se ela acabou.
pub(crate) fn css_timing(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = id_arg(rt, args)?;
    let found = with(|s| {
        let n = s.anims.home(id)?;
        let mut out = Vec::new();
        let t = s.anims.tracks.get(&n)?;
        effects_of(n, t, &mut out);
        // Numa animação, a função de tempo é de cada quadro-chave.
        let own = t.trans.iter().find(|t| t.id == id);
        let easing = own.map_or("linear".into(), |t| t.timing.to_string());
        out.into_iter().find(|e| e.id == id).map(|e| (e, easing))
    });
    let Some((e, easing)) = found else {
        return Ok(Value::Null);
    };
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
    let easing = js_str(rt, &easing);
    let easing = rt.temp_root(easing);
    let row = [
        n(e.delay),
        n(e.duration),
        n(e.iterations),
        direction,
        fill,
        easing,
    ];
    Ok(rt.new_array(&row))
}

/// `N.animFrames(id)`: os quadros de uma animação do CSS, como
/// `[posição, propriedade, valor, função de tempo]`.
pub(crate) fn css_frames(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = id_arg(rt, args)?;
    let rows = with(|s| {
        let n = s.anims.home(id)?;
        let t = s.anims.tracks.get(&n)?.clone();
        let mut out: Vec<(f32, Prop, anim::AnimValue, String)> = Vec::new();
        if let Some(t) = t.trans.iter().find(|t| t.id == id) {
            out.push((0.0, t.prop, t.from.clone(), "linear".into()));
            out.push((1.0, t.prop, t.to.clone(), "linear".into()));
        }
        for r in t.anims.iter().filter(|r| r.id == id) {
            for p in &r.set.props {
                let frames = p.frames.iter();
                out.extend(frames.map(|(at, v, t)| {
                    let t = t.as_ref().unwrap_or(&r.spec.timing);
                    (*at, p.prop, v.clone(), t.to_string())
                }));
            }
        }
        out.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut rows = Vec::new();
        for (at, p, v, easing) in out {
            for name in p.css_names() {
                let text = crate::computed::frame_text(s, n, (p, &v), name);
                rows.push((at, *name, text, easing.clone()));
            }
        }
        Some(rows)
    });
    let rows: Vec<Value> = rows
        .unwrap_or_default()
        .into_iter()
        .map(|(at, name, text, easing)| {
            // Sem o ruído do `f32`.
            let mut row = vec![Value::Number((f64::from(at) * 1e6).round() / 1e6)];
            for t in [name, &text, &easing] {
                let v = js_str(rt, t);
                row.push(rt.temp_root(v));
            }
            let v = rt.new_array(&row);
            rt.temp_root(v)
        })
        .collect();
    Ok(rt.new_array(&rows))
}

/// `N.animClock(id)`: `[início, hora parada, ritmo, à espera]` no relógio da
/// página, ou `null` se a animação não está mais no elemento.
pub(crate) fn clock(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = id_arg(rt, args)?;
    let (clock, offset) = with(|s| (s.anims.clock(id), s.anims.offset));
    let Some(c) = clock else {
        return Ok(Value::Null);
    };
    let opt = |v: Option<f64>| v.map_or(Value::Null, Value::Number);
    let row = [
        opt(c.start.map(|t| t + offset)),
        opt(c.hold),
        Value::Number(c.rate),
        Value::Bool(c.pending),
    ];
    Ok(rt.new_array(&row))
}

/// `N.animClockSet(id, início, hora parada, ritmo, à espera)`. `true`: ela só
/// começa a andar no próximo quadro do motor.
pub(crate) fn clock_set(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = id_arg(rt, args)?;
    let mut opt = |i| match arg(args, i) {
        Value::Null | Value::Undefined => Ok(None),
        _ => num_arg(rt, args, i).map(Some),
    };
    let (start, hold) = (opt(1)?, opt(2)?);
    let rate = num_arg(rt, args, 3)?;
    let pending = matches!(arg(args, 4), Value::Bool(true));
    let waits = with(|s| {
        let a = &mut s.anims;
        let mut c = Clock {
            start: start.map(|t| t - a.offset),
            hold,
            rate,
            pending,
        };
        if !a.embedded {
            c.begin(a.now);
        }
        let Some(n) = a.home(id) else { return false };
        let Some(t) = a.tracks.get_mut(&n) else {
            return false;
        };
        // Daqui em diante manda o script, não o `animation-play-state`.
        for r in t.anims.iter_mut().filter(|r| r.id == id) {
            r.scripted |= r.clock.running() != c.running();
        }
        if let Some(old) = t.clock_mut(id).filter(|old| **old != c) {
            *old = c;
            if let Some(w) = a.watched.get_mut(&id) {
                w.clock = Some(c);
            }
            touch(s, n, &Tracks::default());
        }
        c.pending
    });
    Ok(Value::Bool(waits))
}

/// `N.animForget(id)`: ninguém mais espera por ela.
pub(crate) fn forget(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = id_arg(rt, args)?;
    with(|s| s.anims.watched.remove(&id));
    Ok(Value::Undefined)
}

/// `N.animCancel(id)`: sai do elemento.
pub(crate) fn cancel(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = id_arg(rt, args)?;
    with(|s| {
        s.anims.sources.remove(&id);
        s.anims.watched.remove(&id);
        let Some(n) = s.anims.home(id) else { return };
        if let Some(t) = s.anims.tracks.get_mut(&n) {
            let before = t.clone();
            t.cancel(id);
            touch(s, n, &before);
        }
    });
    Ok(Value::Undefined)
}

/// `N.animWatch(id, hora)`: chama `animDue(id)` em `hora` (relógio da
/// página), quando o relógio dela mudar por fora ou quando ela sumir.
pub(crate) fn watch_one(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = id_arg(rt, args)?;
    let at = num_arg(rt, args, 1)?;
    with(|s| {
        let at = if at.is_nan() {
            f64::INFINITY
        } else {
            at - s.anims.offset
        };
        let clock = s.anims.clock(id);
        s.anims.watched.insert(id, Watched { clock, at });
    });
    Ok(Value::Undefined)
}

/// `N.animEffect(id, elemento, tempos, quadros, pseudo-elemento)`: põe (ou troca) uma animação
/// do script no elemento. Tempos: atraso, espera no fim, duração,
/// repetições, repetição inicial, direção, preenchimento, função de tempo e
/// composição. Quadros: `[posição, função de tempo, composição, propriedade,
/// valor, propriedade, valor...]`.
pub(crate) fn effect(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    use rush_js::embed::array_values;
    let id = id_arg(rt, args)?;
    let Some(node) = node_of(rt, arg(args, 1)) else {
        return Ok(Value::Undefined);
    };
    let node = match part::named(&str_arg(rt, args, 4)?) {
        Some(which) => part::of(node, which),
        None => node,
    };
    let t = array_values(rt, arg(args, 2));
    let num = |i: usize| match t.get(i) {
        Some(Value::Number(n)) => *n as f32,
        _ => 0.0,
    };
    let mut words = Vec::new();
    for v in t.iter().skip(5) {
        words.push(to_str(rt, *v)?);
    }
    let word = |i: usize| words.get(i).map_or("", String::as_str);
    let spec = AnimationSpec {
        name: "".into(),
        delay: num(0),
        end_delay: num(1),
        duration: num(2),
        iterations: num(3),
        iteration_start: num(4),
        direction: match word(0) {
            "reverse" => Direction::Reverse,
            "alternate" => Direction::Alternate,
            "alternate-reverse" => Direction::AlternateReverse,
            _ => Direction::Normal,
        },
        fill: match word(1) {
            "forwards" => FillMode::Forwards,
            "backwards" => FillMode::Backwards,
            "both" => FillMode::Both,
            _ => FillMode::None,
        },
        timing: timing(word(2)).unwrap_or(Timing::Linear),
        composite: anim::kw_composite(word(3)).unwrap_or_default(),
        paused: false,
    };
    let mut frames = Vec::new();
    for f in array_values(rt, arg(args, 3)) {
        let row = array_values(rt, f);
        let mut text = Vec::with_capacity(row.len());
        for v in row.iter().skip(1) {
            text.push(to_str(rt, *v)?);
        }
        let pairs = text.get(2..).unwrap_or_default().chunks_exact(2);
        frames.push(SourceFrame {
            offset: match row.first() {
                Some(Value::Number(n)) => *n as f32,
                _ => 0.0,
            },
            timing: text
                .first()
                .and_then(|t| timing(t))
                .unwrap_or(Timing::Linear),
            composite: text
                .get(1)
                .and_then(|c| anim::kw_composite(c))
                .unwrap_or_default(),
            decls: pairs
                .map(|p| (p[0].clone(), rush_css::parse_value(&p[1])))
                .collect(),
        });
    }
    with(|s| {
        crate::computed::ensure_styles(s);
        let src = Source { node, frames };
        let props = resolve(s, &src);
        s.anims.sources.insert(id, src);
        let clock = s.anims.clock(id).unwrap_or_else(|| s.anims.fresh());
        let old = s.anims.home(id);
        if let Some(old) = old.filter(|o| *o != node) {
            if let Some(t) = s.anims.tracks.get_mut(&old) {
                let before = t.clone();
                t.cancel(id);
                touch(s, old, &before);
            }
        }
        let t = s.anims.tracks.entry(node).or_default();
        let before = t.clone();
        let new = Scripted {
            id,
            spec,
            props,
            clock,
        };
        match t.scripts.iter_mut().find(|x| x.id == id) {
            Some(x) => *x = new,
            None => {
                t.scripts.push(new);
                t.scripts.sort_by_key(|x| x.id);
            }
        }
        touch(s, node, &before);
    });
    Ok(Value::Undefined)
}
