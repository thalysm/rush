//! Propriedades personalizadas registradas (`@property`): o valor computado
//! de cada elemento e os valores que as animações põem no lugar.

use std::cell::RefCell;
use std::sync::{Arc, Mutex};

use rush_css::{is_wide, parse_color, Declaration, PropertyRule, Syntax, Value};
use rush_dom::NodeMap;

use crate::anim::lerp_color;
use crate::apply::unit_px;
use crate::fx::FxMap;
use crate::{has_var, substitute, LenCtx, NodeId, VarScope, Vars};

/// As registradas com sintaxe, por nome (a última regra de cada um vale).
pub(crate) struct Registry<'a>(FxMap<&'a str, &'a PropertyRule>);

impl<'a> Registry<'a> {
    pub fn new(rules: impl Iterator<Item = &'a PropertyRule>) -> Self {
        let mut map = FxMap::default();
        for r in rules {
            if r.syntax.is_some() {
                map.insert(&*r.name, r);
            } else {
                map.remove(&*r.name);
            }
        }
        Registry(map)
    }

    /// O valor da declaração muda de um elemento para o outro (`2em`)?
    pub fn varies(&self, d: &Declaration) -> bool {
        d.name.starts_with("--") && self.0.contains_key(&*d.name) && relative(&d.value)
    }

    /// Troca as declarações de `scope` pelo valor computado: `2em` vira px,
    /// e o que não segue a sintaxe vale `unset`. `ctx` dá as medidas do
    /// elemento, que quase nunca fazem falta.
    pub fn compute(&self, scope: &mut Vars, parent: &Vars, ctx: &dyn Fn(&Vars) -> LenCtx) {
        if self.0.is_empty() {
            return;
        }
        let own = scope.own.iter();
        let typed = own.filter_map(|(n, v)| Some((*self.0.get(&**n)?, v)));
        let mut lens: Option<LenCtx> = None;
        let mut done: Vec<(Box<str>, Vec<Value>)> = Vec::new();
        for (rule, raw) in typed {
            let initial = || rule.initial.clone().unwrap_or_default();
            let unset = |inherits: bool| match parent.get(&rule.name) {
                Some(v) if inherits => v.clone(),
                _ => initial(),
            };
            let v = match &raw[..] {
                [Value::Ident(k)] if is_wide(k) => match &*k.to_ascii_lowercase() {
                    "initial" => initial(),
                    "inherit" => unset(true),
                    _ => unset(rule.inherits),
                },
                _ => {
                    let mut px = |n: f32, u: &str| {
                        let c = lens.get_or_insert_with(|| ctx(scope));
                        Some(unit_px(n, u, c)? / c.zoom)
                    };
                    computed(rule, raw, scope, &mut px).unwrap_or_else(|| unset(rule.inherits))
                }
            };
            if v != *raw {
                done.push((rule.name.clone(), v));
            }
        }
        if done.is_empty() {
            return;
        }
        if let Some(s) = Arc::get_mut(scope) {
            s.own.extend(done);
        }
    }

    /// Os valores que uma animação acabou de pôr em `scope`, de volta à
    /// sintaxe de cada propriedade.
    pub fn settle(&self, scope: &mut Vars) {
        let own = scope.own.iter();
        let fix = own.filter_map(|(n, v)| {
            let syntax = self.0.get(&**n)?.syntax.as_ref()?;
            Some((n.clone(), syntax.between(v)?))
        });
        let done: Vec<_> = fix.collect();
        if let Some(s) = Arc::get_mut(scope) {
            s.own.extend(done);
        }
    }

    /// O valor computado de uma declaração de `@keyframes`; `None` se ela
    /// não vale.
    pub fn keyframe(
        &self,
        name: &str,
        v: &[Value],
        scope: &Vars,
        c: &LenCtx,
    ) -> Option<Vec<Value>> {
        match self.0.get(name) {
            Some(rule) => computed(rule, v, scope, &mut |n, u| Some(unit_px(n, u, c)? / c.zoom)),
            None => plain(v, scope),
        }
    }

    pub fn is_typed(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }
}

fn relative(v: &[Value]) -> bool {
    v.iter().any(|v| match v {
        Value::Dim(_, u) => {
            &**u != "px" && rush_css::math::unit_kind(u) == Some(rush_css::math::Kind::Length)
        }
        Value::Func(n, a) => &**n == "var" || relative(a),
        Value::Ident(k) => is_wide(k),
        _ => false,
    })
}

fn plain(v: &[Value], scope: &Vars) -> Option<Vec<Value>> {
    if has_var(v) {
        substitute(v, scope, 0)
    } else {
        Some(v.to_vec())
    }
}

fn computed(
    rule: &PropertyRule,
    v: &[Value],
    scope: &Vars,
    px: &mut dyn FnMut(f32, &str) -> Option<f32>,
) -> Option<Vec<Value>> {
    let syntax: &Syntax = rule.syntax.as_ref()?;
    syntax.compute(plain(v, scope)?, px)
}

// ------------------------------------------------------------- animação

/// Uma propriedade personalizada, por número: cabe em [`crate::anim::Prop`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VarId(u32);

static NAMES: Mutex<Vec<Arc<str>>> = Mutex::new(Vec::new());

/// Só as que alguma animação ou transição cita ganham número: o resto do
/// limite é folga contra uma página que invente nomes sem parar.
const MAX_NAMES: usize = 4096;

impl VarId {
    pub fn of(name: &str) -> Option<VarId> {
        let mut l = NAMES.lock().ok()?;
        let i = l.iter().position(|n| **n == *name).or_else(|| {
            (l.len() < MAX_NAMES).then(|| {
                l.push(name.into());
                l.len() - 1
            })
        });
        Some(VarId(i? as u32))
    }

    pub fn name(self) -> Arc<str> {
        let l = NAMES.lock();
        l.map_or_else(|_| "".into(), |l| l[self.0 as usize].clone())
    }
}

/// O que as animações mostram agora em cada elemento.
pub type Animated = NodeMap<Vec<(VarId, Arc<[Value]>)>>;

/// Elementos cujo valor animado não é o mesmo nos dois.
pub fn changed(a: &Animated, b: &Animated) -> Vec<NodeId> {
    let gone = a.keys().filter(|n| !b.contains_key(n));
    let all = b.keys().chain(gone).copied();
    all.filter(|n| a.get(n) != b.get(n)).collect()
}

thread_local! {
    static ANIMATED: RefCell<Arc<Animated>> = RefCell::default();
}

/// Roda `f`, uma cascata, com os valores animados no lugar dos declarados.
pub fn with_animated<T>(map: &Arc<Animated>, f: impl FnOnce() -> T) -> T {
    let old = ANIMATED.replace(map.clone());
    let out = f();
    ANIMATED.set(old);
    out
}

pub(crate) fn set_animated(map: Arc<Animated>) {
    ANIMATED.set(map);
}

pub(crate) fn animated() -> Arc<Animated> {
    ANIMATED.with_borrow(Arc::clone)
}

/// O escopo de `id` com os valores animados, se ele tem algum.
pub(crate) fn overlay(id: NodeId, scope: &Vars) -> Option<Vars> {
    let map = animated();
    let decl = |(n, v): &(VarId, Arc<[Value]>)| Declaration {
        name: (&*n.name()).into(),
        value: v.to_vec(),
        important: false,
        quirk: false,
    };
    let l: Vec<Declaration> = map.get(&id)?.iter().map(decl).collect();
    Some(VarScope::child(scope, &l.iter().collect::<Vec<_>>()))
}

/// O valor em `t`; `None` se não há caminho entre os dois.
pub(crate) fn lerp(a: &[Value], b: &[Value], t: f32) -> Option<Vec<Value>> {
    let pairs = a.iter().zip(b).filter(|_| a.len() == b.len());
    let mid: Vec<Value> = pairs.map(|(a, b)| blend(a, b, t)).collect::<Option<_>>()?;
    (mid.len() == b.len()).then_some(mid)
}

fn blend(a: &Value, b: &Value, t: f32) -> Option<Value> {
    if a == b {
        return Some(a.clone());
    }
    if let (Some(a), Some(b)) = (parse_color(a), parse_color(b)) {
        let c = lerp_color(a, b, t);
        let hex = format!("{:02x}{:02x}{:02x}{:02x}", c.r, c.g, c.b, c.a);
        return Some(Value::Hash(hex.into()));
    }
    let mid = |a: f32, b: f32| a + (b - a) * t;
    Some(match (a, b) {
        (Value::Number(a), Value::Number(b)) => Value::Number(mid(*a, *b)),
        (Value::Percent(a), Value::Percent(b)) => Value::Percent(mid(*a, *b)),
        (Value::Dim(a, u), Value::Dim(b, v)) if u == v => Value::Dim(mid(*a, *b), u.clone()),
        (Value::Dim(x, u), Value::Dim(y, v)) => {
            let ((x, k), (y, l)) = (
                rush_css::math::canonical(*x, u)?,
                rush_css::math::canonical(*y, v)?,
            );
            if k != l {
                return None;
            }
            let unit = match k {
                rush_css::math::Kind::Angle => "deg",
                rush_css::math::Kind::Time => "ms",
                rush_css::math::Kind::Resolution => "dppx",
                _ => return None,
            };
            Value::Dim(mid(x, y), unit.into())
        }
        (Value::Func(f, x), Value::Func(g, y)) if f == g && x.len() == y.len() => {
            let args = x.iter().zip(y).map(|(a, b)| blend(a, b, t));
            Value::Func(f.clone(), args.collect::<Option<_>>()?)
        }
        (Value::Dim(..) | Value::Percent(_), Value::Dim(..) | Value::Percent(_)) => {
            let part = |v: &Value, k: f32| {
                let args = vec![v.clone(), Value::Delim('*'), Value::Number(k)];
                Value::Func("calc".into(), args)
            };
            let sum = vec![part(a, 1.0 - t), Value::Delim('+'), part(b, t)];
            Value::Func("calc".into(), sum)
        }
        _ => return None,
    })
}
