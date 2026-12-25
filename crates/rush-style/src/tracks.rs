//! As faixas de um elemento: transições, animações do CSS e as que o script
//! criou (`element.animate()`), com o relógio de cada uma.
//!
//! O motor e a página guardam cada um a sua cópia. Quem anda com elas quadro
//! a quadro é o motor; a página mexe na dela (`pause()`, `currentTime`, uma
//! transição que começa numa leitura de `offsetWidth`) e o motor adota.

use std::sync::Arc;

use crate::anim::{self, AnimValue, AnimationSpec, KeyframeSet, Prop, Timing, Transition};
use crate::animatable::Other;
use crate::{ComputedStyle, Display, Len};

/// Relógio de uma faixa (Web Animations 1, seção 4.4): a hora dela é
/// `(agora - start) * rate`, ou `hold` enquanto está parada. Em ms.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Clock {
    pub start: Option<f64>,
    pub hold: Option<f64>,
    pub rate: f64,
    /// Criada pela página: começa a contar no quadro em que o motor a vê.
    pub pending: bool,
}

impl Clock {
    pub fn at(now: f64) -> Clock {
        Clock {
            start: Some(now),
            hold: None,
            rate: 1.0,
            pending: false,
        }
    }

    pub fn waiting() -> Clock {
        Clock {
            start: None,
            hold: Some(0.0),
            rate: 1.0,
            pending: true,
        }
    }

    pub fn time(&self, now: f64) -> f64 {
        match (self.hold, self.start) {
            (Some(h), _) => h,
            (None, Some(s)) => (now - s) * self.rate,
            (None, None) => 0.0,
        }
    }

    pub fn running(&self) -> bool {
        self.hold.is_none() && self.start.is_some() && self.rate != 0.0
    }

    /// Quando a faixa passa por `t` (infinito: nunca, do jeito que está).
    pub fn when(&self, t: f64) -> f64 {
        match self.start.filter(|_| self.running()) {
            Some(s) => s + t / self.rate,
            None => f64::INFINITY,
        }
    }

    pub fn pause(&mut self, now: f64) {
        *self = Clock {
            start: None,
            hold: Some(self.time(now)),
            pending: false,
            ..*self
        };
    }

    pub fn resume(&mut self, now: f64) {
        self.pending = false;
        if self.rate == 0.0 {
            return;
        }
        if let Some(h) = self.hold.take() {
            self.start = Some(now - h / self.rate);
        }
    }

    /// Chegou a hora de quem estava à espera do primeiro quadro.
    pub fn begin(&mut self, now: f64) {
        if self.pending {
            self.resume(now);
        }
    }
}

/// Como o valor se junta ao que já vale (`composite`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Composite {
    #[default]
    Replace,
    Add,
    Accumulate,
}

/// Uma animação do CSS em curso.
#[derive(Clone, Debug, PartialEq)]
pub struct Running {
    pub id: u64,
    /// Posição na lista de `animation-name` (o par nome/posição identifica).
    pub index: usize,
    pub spec: AnimationSpec,
    pub set: Arc<KeyframeSet>,
    pub clock: Clock,
    /// `Animation.cancel()`: não vale mais, até o `animation-name` mudar.
    pub cancelled: bool,
    /// Quem pausa e solta é o script, não o `animation-play-state`.
    pub scripted: bool,
}

/// Um quadro-chave de `element.animate()`. Sem valor: o do elemento.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub offset: f32,
    pub value: Option<AnimValue>,
    pub timing: Timing,
    pub composite: Composite,
}

/// Uma animação criada pelo script.
#[derive(Clone, Debug, PartialEq)]
pub struct Scripted {
    pub id: u64,
    pub spec: AnimationSpec,
    /// Os quadros de cada propriedade, em ordem.
    pub props: Vec<(Prop, Vec<Frame>)>,
    pub clock: Clock,
}

/// Tudo o que está em curso num elemento.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tracks {
    pub anims: Vec<Running>,
    pub trans: Vec<Transition>,
    pub scripts: Vec<Scripted>,
}

impl Tracks {
    pub fn is_empty(&self) -> bool {
        self.anims.is_empty() && self.trans.is_empty() && self.scripts.is_empty()
    }

    /// As propriedades que alguma faixa mostra.
    pub fn props(&self) -> impl Iterator<Item = Prop> + '_ {
        let css = self.anims.iter().filter(|r| !r.cancelled);
        let trans = self.trans.iter().map(|t| t.prop);
        trans
            .chain(css.flat_map(|r| r.set.props.iter().map(|p| p.prop)))
            .chain(
                self.scripts
                    .iter()
                    .flat_map(|s| s.props.iter().map(|p| p.0)),
            )
    }

    /// Os valores em `now`, sobre o estilo `base` numa caixa de `bx` px.
    pub fn sampled(
        &self,
        base: &ComputedStyle,
        now: f64,
        bx: (f32, f32),
    ) -> Vec<(Prop, AnimValue)> {
        let mut out = Vec::new();
        for r in self.anims.iter().filter(|r| !r.cancelled) {
            let Some(p) = r
                .spec
                .progress(r.clock.time(now) as f32, r.clock.rate < 0.0)
            else {
                continue;
            };
            if r.spec.composite == Composite::Replace {
                r.set.sample(p, &r.spec.timing, bx, &mut out);
                continue;
            }
            let mut mine = Vec::new();
            r.set.sample(p, &r.spec.timing, bx, &mut mine);
            for (p, v) in mine {
                let v = compose(r.spec.composite, &under(&out, base, p), v);
                put(&mut out, p, v);
            }
        }
        for t in &self.trans {
            // Uma animação na mesma propriedade ganha da transição... exceto
            // que, pela cascata, transições ficam por cima: vale a ordem.
            put(&mut out, t.prop, t.sample(now, bx));
        }
        for s in &self.scripts {
            let time = s.clock.time(now) as f32;
            let Some(p) = s.spec.progress(time, s.clock.rate < 0.0) else {
                continue;
            };
            let p = s.spec.timing.eval(p);
            for (prop, frames) in &s.props {
                let below = under(&out, base, *prop);
                if let Some(v) = between(frames, p, &below, s.spec.composite, bx) {
                    put(&mut out, *prop, v);
                }
            }
        }
        out
    }

    /// Quando os valores mudam: (início, fim), na linha do tempo.
    pub fn window(&self) -> Option<(f64, f64)> {
        let mut win: Option<(f64, f64)> = None;
        let mut add = |c: &Clock, from: f64, to: f64| {
            if !c.running() {
                return;
            }
            let (a, b) = (c.when(from), c.when(to));
            let (a, b) = if c.rate < 0.0 { (b, a) } else { (a, b) };
            let (a, b) = (if a.is_nan() { f64::NEG_INFINITY } else { a }, b.max(a));
            win = Some(win.map_or((a, b), |(x, y)| (x.min(a), y.max(b))));
        };
        // Animações só de propriedades que não sabemos animar não pedem
        // quadros (os eventos delas saem do mesmo jeito).
        let known = |r: &&Running| !r.cancelled && !r.set.props.is_empty();
        for r in self.anims.iter().filter(known) {
            add(&r.clock, r.spec.delay.max(0.0) as f64, r.spec.end());
        }
        for t in &self.trans {
            add(&t.clock, t.delay.max(0.0) as f64, t.end());
        }
        for s in self.scripts.iter().filter(|s| !s.props.is_empty()) {
            add(&s.clock, s.spec.delay.max(0.0) as f64, s.spec.end());
        }
        win
    }

    /// Começa, mantém ou encerra as animações do CSS conforme o estilo.
    /// `fresh` é o relógio das novas. `true`: alguma começou.
    pub fn sync_css(&mut self, style: &ComputedStyle, now: f64, fresh: Clock) -> bool {
        let specs = match &style.animation {
            Some(a) if style.display != Display::None => a.specs(),
            _ => Vec::new(),
        };
        let mut started = false;
        let mut old = std::mem::take(&mut self.anims);
        for (index, spec, set) in specs {
            let same = |r: &Running| r.index == index && r.spec.name == spec.name;
            let mut r = match old.iter().position(same) {
                Some(i) => old.remove(i),
                None => {
                    started = true;
                    Running {
                        id: anim::next_id(),
                        index,
                        spec: spec.clone(),
                        set: set.clone(),
                        clock: fresh,
                        cancelled: false,
                        scripted: false,
                    }
                }
            };
            if !r.scripted {
                match (spec.paused, r.clock.start) {
                    (true, Some(_)) => r.clock.pause(now),
                    (true, None) => r.clock.pending = false,
                    (false, None) if !r.clock.pending => r.clock.resume(now),
                    _ => {}
                }
            }
            (r.spec, r.set) = (spec, set);
            self.anims.push(r);
        }
        // O script tinha tomado conta de uma que o CSS tirou.
        self.scripts.retain(|s| !old.iter().any(|r| r.id == s.id));
        started
    }

    /// O estilo passou de `old` para `new`: transições que começam, viram ou
    /// acabam, e as animações do CSS. `true`: uma animação começou.
    pub fn restyled(
        &mut self,
        old: &ComputedStyle,
        new: &ComputedStyle,
        now: f64,
        fresh: Clock,
        bx: (f32, f32),
    ) -> bool {
        self.transitions(old, new, now, fresh, bx);
        self.sync_css(new, now, fresh)
    }

    /// Só a parte das transições de [`Tracks::restyled`].
    pub fn transitions(
        &mut self,
        old: &ComputedStyle,
        new: &ComputedStyle,
        now: f64,
        fresh: Clock,
        bx: (f32, f32),
    ) {
        if old.transition.is_none() && new.transition.is_none() && self.trans.is_empty() {
            return;
        }
        // Sem caixa antes ou depois não há de onde nem para onde ir, a não
        // ser que o próprio `display` faça a troca (ou ainda a esteja fazendo).
        if old.display == Display::None && !self.leaving(now)
            || new.display == Display::None && !new.leaves()
        {
            self.trans.clear();
            return;
        }
        let shown = match self.is_empty() {
            true => Vec::new(),
            false => self.sampled(old, now, bx),
        };
        let current = |p: Prop| under(&shown, old, p);
        anim::update_transitions(&mut self.trans, old, new, now, fresh, &current, bx);
    }

    /// O elemento acaba de aparecer: as transições que partem do
    /// `@starting-style`. `true`: alguma começou.
    pub fn enter(&mut self, new: &ComputedStyle, now: f64, fresh: Clock, bx: (f32, f32)) -> bool {
        let Some(start) = &new.ext().starting else {
            return false;
        };
        let before = self.trans.len();
        let current = |p: Prop| anim::read(p, start);
        anim::update_transitions(&mut self.trans, start, new, now, fresh, &current, bx);
        self.trans.len() != before
    }

    /// A troca de `display` ainda está em curso?
    pub fn leaving(&self, now: f64) -> bool {
        let mut all = self.trans.iter();
        all.any(|t| t.prop == Prop::Other(Other::Display) && !t.finished(now))
    }

    /// Segue de onde `old`, as faixas do mesmo elemento em outro motor,
    /// estava.
    pub fn resume(&mut self, old: &Tracks) {
        for r in &mut self.anims {
            let same = |o: &&Running| o.index == r.index && o.spec.name == r.spec.name;
            if let Some(o) = old.anims.iter().find(same) {
                (r.id, r.clock) = (o.id, o.clock);
                (r.cancelled, r.scripted) = (o.cancelled, o.scripted);
            }
        }
        self.trans.clone_from(&old.trans);
        self.scripts.clone_from(&old.scripts);
    }

    pub fn clocks_mut(&mut self) -> impl Iterator<Item = &mut Clock> {
        let css = self.anims.iter_mut().map(|r| &mut r.clock);
        let trans = self.trans.iter_mut().map(|t| &mut t.clock);
        let scripts = self.scripts.iter_mut().map(|s| &mut s.clock);
        css.chain(trans).chain(scripts)
    }

    /// Começa a contar o tempo de quem a página criou desde o último quadro.
    pub fn begin(&mut self, now: f64) {
        self.clocks_mut().for_each(|c| c.begin(now));
    }

    /// O relógio da faixa `id`.
    pub fn clock_mut(&mut self, id: u64) -> Option<&mut Clock> {
        let css = self.anims.iter_mut().filter(|r| !r.cancelled);
        let css = css.map(|r| (r.id, &mut r.clock));
        let trans = self.trans.iter_mut().map(|t| (t.id, &mut t.clock));
        let scripts = self.scripts.iter_mut().map(|s| (s.id, &mut s.clock));
        let mut all = css.chain(trans).chain(scripts);
        all.find(|(i, _)| *i == id).map(|(_, c)| c)
    }

    /// Tira a faixa `id`. Uma animação do CSS fica marcada, senão o próximo
    /// estilo a começaria de novo.
    pub fn cancel(&mut self, id: u64) {
        self.trans.retain(|t| t.id != id);
        self.scripts.retain(|s| s.id != id);
        if let Some(r) = self.anims.iter_mut().find(|r| r.id == id) {
            r.cancelled = true;
        }
    }
}

fn put(out: &mut Vec<(Prop, AnimValue)>, p: Prop, v: AnimValue) {
    out.retain(|(q, _)| *q != p);
    out.push((p, v));
}

/// O valor de `p` antes da próxima faixa.
fn under(shown: &[(Prop, AnimValue)], base: &ComputedStyle, p: Prop) -> AnimValue {
    let hit = shown.iter().rev().find(|(q, _)| *q == p);
    hit.map_or_else(|| anim::read(p, base), |(_, v)| v.clone())
}

/// Valor dos quadros em `p` (que passa de 0..1 com `cubic-bezier`).
fn between(
    frames: &[Frame],
    p: f32,
    below: &AnimValue,
    composite: Composite,
    bx: (f32, f32),
) -> Option<AnimValue> {
    let value = |f: &Frame| match &f.value {
        None => below.clone(),
        Some(v) => {
            let own = f.composite;
            let how = if own == Composite::Replace {
                composite
            } else {
                own
            };
            compose(how, below, v.clone())
        }
    };
    let last = frames.len().checked_sub(1)?;
    if last == 0 {
        return Some(value(&frames[0]));
    }
    // Quadros na mesma posição: antes de 0 vale o primeiro, depois o último.
    let i = match p {
        p if p < 0.0 => frames.iter().rposition(|f| f.offset <= 0.0).unwrap_or(0),
        p if p >= 1.0 => {
            frames
                .iter()
                .position(|f| f.offset >= 1.0)
                .unwrap_or(last)
                .max(1)
                - 1
        }
        p => frames.iter().rposition(|f| f.offset <= p).unwrap_or(0),
    }
    .min(last - 1);
    let (a, b) = (&frames[i], &frames[i + 1]);
    let gap = b.offset - a.offset;
    let local = if gap > 0.0 { (p - a.offset) / gap } else { 1.0 };
    let t = a.timing.eval(local);
    Some(anim::interpolate(&value(a), &value(b), t, bx))
}

fn add_len(a: Len, b: Len) -> Option<Len> {
    let parts = |l: Len| match l {
        Len::Px(p) => Some((p, 0.0)),
        Len::Pct(f) => Some((0.0, f)),
        Len::Calc(p, f) => Some((p, f)),
        _ => None,
    };
    let ((ap, af), (bp, bf)) = (parts(a)?, parts(b)?);
    Some(match (ap + bp, af + bf) {
        (p, 0.0) => Len::Px(p),
        (0.0, f) => Len::Pct(f),
        (p, f) => Len::Calc(p, f),
    })
}

fn join<T: Clone>(a: &Option<Arc<[T]>>, b: &Option<Arc<[T]>>) -> Option<Arc<[T]>> {
    match (a, b) {
        (None, x) | (x, None) => x.clone(),
        (Some(a), Some(b)) => Some(a.iter().chain(b.iter()).cloned().collect()),
    }
}

/// `v` por cima de `below`, somado ou no lugar.
pub fn compose(how: Composite, below: &AnimValue, v: AnimValue) -> AnimValue {
    if how == Composite::Replace {
        return v;
    }
    let sum = |a: u8, b: u8| a.saturating_add(b);
    let color = |a: rush_gfx::Color, b: rush_gfx::Color| rush_gfx::Color {
        r: sum(a.r, b.r),
        g: sum(a.g, b.g),
        b: sum(a.b, b.b),
        a: sum(a.a, b.a),
    };
    match (below, &v) {
        (AnimValue::Num(a), AnimValue::Num(b)) => AnimValue::Num(a + b),
        (AnimValue::Len(a), AnimValue::Len(b)) => add_len(*a, *b).map_or(v, AnimValue::Len),
        (AnimValue::Translate(a), AnimValue::Translate(b)) => {
            match (add_len(a[0], b[0]), add_len(a[1], b[1])) {
                (Some(x), Some(y)) => AnimValue::Translate([x, y]),
                _ => v,
            }
        }
        (AnimValue::Scale(a), AnimValue::Scale(b)) => AnimValue::Scale(match how {
            Composite::Add => [a[0] * b[0], a[1] * b[1]],
            _ => [a[0] + b[0] - 1.0, a[1] + b[1] - 1.0],
        }),
        (AnimValue::Transform(a), AnimValue::Transform(b)) => AnimValue::Transform(join(a, b)),
        (AnimValue::Filters(a), AnimValue::Filters(b)) => AnimValue::Filters(join(a, b)),
        (AnimValue::Shadows(a), AnimValue::Shadows(b)) => AnimValue::Shadows(join(a, b)),
        (AnimValue::Color(a), AnimValue::Color(b)) => AnimValue::Color(color(*a, *b)),
        _ => v,
    }
}

impl ComputedStyle {
    /// O `display` faz transição: quem o perde ainda aparece até o fim dela.
    pub fn leaves(&self) -> bool {
        self.transition.as_ref().is_some_and(|l| {
            let spec = l.spec_for(Prop::Other(Other::Display));
            spec.is_some_and(|s| s.discrete && s.duration > 0.0)
        })
    }

    /// `display: none` que esconde os filhos na hora: ninguém pergunta pelo
    /// estilo deles.
    pub fn skips_children(&self) -> bool {
        self.display == Display::None && !self.leaves()
    }
}

/// Leva para `to` as propriedades animáveis em que `a` e `b` diferem, com o
/// valor de `from`.
pub fn carry(to: &mut ComputedStyle, from: &ComputedStyle, a: &ComputedStyle, b: &ComputedStyle) {
    let others = Other::ALL.iter().map(|o| Prop::Other(*o));
    for p in Prop::ALL.into_iter().chain(others) {
        if anim::read(p, a) != anim::read(p, b) {
            anim::write(p, to, &anim::read(p, from));
        }
    }
    // As personalizadas moram na lista de transições.
    let vars = b.transition.as_deref().map_or(&[][..], |t| &t.vars);
    for &(id, _) in vars {
        let p = Prop::Var(id);
        let (true, AnimValue::Tokens(Some(v))) =
            (anim::read(p, a) != anim::read(p, b), anim::read(p, from))
        else {
            continue;
        };
        let list = to.transition.as_mut().map(Arc::make_mut);
        let slot = list.and_then(|l| l.vars.iter_mut().find(|x| x.0 == id));
        if let Some(slot) = slot {
            slot.1 = v;
        }
    }
}
