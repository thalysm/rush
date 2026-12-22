//! A cascata em várias threads. O estilo de um elemento depende do pai e das
//! folhas, não dos primos: o tronco da árvore (os elementos com muita coisa
//! embaixo) é calculado primeiro, e os galhos se repartem entre as threads.
//!
//! O que fica dentro de um host de shadow root vai no tronco: lá a herança
//! passa pelos slots.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use rush_dom::{Document, NodeId};

use crate::{
    ancestor_bloom, element_bloom, Bloom, Cascade, ComputedStyle, Display, FxMap, HasMemo, Inherit,
    RawVars, StyleMemo, Styles, Vars,
};

/// Com menos que isto de trabalho, abrir threads custa mais do que ajuda.
const WORTH: usize = 500;
const MAX_THREADS: usize = 8;

thread_local! {
    static GRAIN: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// Para testes: reparte qualquer documento, em galhos de até `grain`
/// elementos (`None`: só quando compensa).
#[doc(hidden)]
pub fn split_small_documents(grain: Option<usize>) {
    GRAIN.with(|g| g.set(grain));
}

pub(crate) fn forced_on() -> bool {
    GRAIN.with(|g| g.get()).is_some()
}

/// Os galhos que podem ser calculados à parte, em ordem de documento.
pub(crate) struct Plan {
    groups: Vec<Group>,
    /// O nó está num dos galhos (não é do tronco).
    inside: Vec<bool>,
    /// Posição de cada nó na ordem do documento.
    pos: Vec<u32>,
}

#[derive(Default)]
struct Group {
    roots: Vec<NodeId>,
    elements: usize,
}

fn threads() -> usize {
    static N: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *N.get_or_init(|| {
        // `RUSH_STYLE_THREADS=1`: tudo numa só, para comparar.
        let asked = std::env::var("RUSH_STYLE_THREADS").ok();
        if let Some(n) = asked.and_then(|v| v.parse().ok()) {
            return n;
        }
        let n = std::thread::available_parallelism().map_or(1, |n| n.get());
        n.min(MAX_THREADS)
    })
}

impl Plan {
    /// Reparte `doc`; `None` se ele é pequeno ou há um núcleo só.
    pub fn new(doc: &Document) -> Option<Plan> {
        let grain = GRAIN.with(|g| g.get());
        if grain.is_none() && (threads() < 2 || doc.len() < WORTH) {
            return None;
        }
        Self::with_grain(doc, grain)
    }

    fn with_grain(doc: &Document, grain: Option<usize>) -> Option<Plan> {
        let n = doc.len();
        let order: Vec<NodeId> = doc.descendants(NodeId::ROOT).collect();
        let mut size = vec![0u32; n];
        let mut held = vec![false; n];
        let shadows = doc.has_shadows();
        for &id in order.iter().rev() {
            if doc.element(id).is_some() {
                size[id.index()] += 1;
                held[id.index()] |= shadows && doc.shadow_root(id).is_some();
            }
            if let Some(p) = doc.parent(id) {
                size[p.index()] += size[id.index()];
                held[p.index()] |= held[id.index()];
            }
        }
        let total = size[NodeId::ROOT.index()] as usize;
        if grain.is_none() && total < WORTH {
            return None;
        }
        let grain = grain.unwrap_or_else(|| (total / (threads() * 4)).max(48));
        let mut plan = Plan {
            groups: Vec::new(),
            inside: vec![false; n],
            pos: vec![u32::MAX; n],
        };
        let mut open = Group::default();
        let mut under = vec![false; n];
        for (i, &id) in order.iter().enumerate() {
            let x = id.index();
            plan.pos[x] = i as u32;
            let Some(p) = doc.parent(id) else { continue };
            if plan.inside[p.index()] {
                plan.inside[x] = true;
                continue;
            }
            // Embaixo de um host, tudo é tronco; a raiz do documento também.
            under[x] = shadows && (under[p.index()] || doc.shadow_root(p).is_some());
            let small = size[x] as usize <= grain && size[x] > 0;
            if held[x]
                || under[x]
                || !small
                || doc.element(id).is_none()
                || doc.element(p).is_none()
            {
                continue;
            }
            plan.inside[x] = true;
            open.roots.push(id);
            open.elements += size[x] as usize;
            if open.elements >= grain {
                plan.groups.push(std::mem::take(&mut open));
            }
        }
        if !open.roots.is_empty() {
            plan.groups.push(open);
        }
        (!plan.groups.is_empty()).then_some(plan)
    }

    pub fn holds(&self, id: NodeId) -> bool {
        self.inside.get(id.index()).copied().unwrap_or(false)
    }

    /// Põe em ordem de documento; o que é de um shadow root fica logo depois
    /// do host.
    pub fn sort<T>(&self, doc: &Document, list: &mut [(NodeId, T)]) {
        list.sort_by_cached_key(|(n, _)| {
            let mut n = *n;
            loop {
                match self.pos.get(n.index()) {
                    Some(&p) if p != u32::MAX => return p,
                    _ => match doc.shadow_host(doc.root_of(n)) {
                        Some(h) => n = h,
                        None => return u32::MAX,
                    },
                }
            }
        });
    }
}

/// O que recalcular: `None` = tudo (o documento ainda não tem estilos).
#[derive(Clone, Copy)]
pub(crate) struct Forced<'a> {
    pub force: &'a [bool],
    /// Elementos do tronco que mudaram: os filhos são recalculados.
    pub dirty: &'a [bool],
}

/// Entrada de estilo de um elemento: uma que já existia ou uma da parte.
#[derive(Clone, Copy, PartialEq)]
enum At {
    Old(u32),
    New(u32),
}

/// O que uma parte calculou de um elemento. Em `vars` e `raw`, `None` = fica
/// o que a memória já tem.
struct Out {
    id: NodeId,
    at: At,
    vars: Option<Option<Vars>>,
    raw: Option<Option<RawVars>>,
}

#[derive(Default)]
struct Part {
    out: Vec<Out>,
    table: Vec<Arc<ComputedStyle>>,
    changed: Vec<(NodeId, Arc<ComputedStyle>)>,
    computed: usize,
}

/// O estilo de um elemento, onde ficou, e as variáveis que ele passa adiante.
type Fresh = (Arc<ComputedStyle>, At, Option<Vars>, Option<RawVars>);

/// Um ancestral do elemento em curso.
struct Frame {
    id: NodeId,
    /// Calculado agora; senão vale o que está em `styles` e na memória.
    new: Option<Fresh>,
    dirty: bool,
    bloom: Option<Bloom>,
    /// Entrada do último filho calculado (irmãos iguais a repartem).
    last: Option<(Arc<ComputedStyle>, At)>,
}

/// Lado de fora de uma parte: tudo o que ela só lê.
struct Base<'a, 'c> {
    doc: &'a Document,
    cascade: &'a Cascade<'c>,
    styles: &'a Styles,
    memo: &'a StyleMemo,
    root_font: f32,
    forced: Option<Forced<'a>>,
}

fn bloom_at(doc: &Document, stack: &mut [Frame], blooms: &mut FxMap<NodeId, Bloom>) -> Bloom {
    let known = stack.iter().rposition(|f| f.bloom.is_some());
    let mut from = known.map_or(0, |i| i + 1);
    let mut b = match known.and_then(|i| stack[i].bloom) {
        Some(b) => b,
        None => {
            // O primeiro da pilha é do tronco.
            let b = ancestor_bloom(doc, stack[0].id, blooms);
            stack[0].bloom = Some(b);
            from = 1;
            b
        }
    };
    for f in &mut stack[from..] {
        if let Some(el) = doc.element(f.id) {
            b = b.join(element_bloom(el));
        }
        f.bloom = Some(b);
    }
    b
}

impl Base<'_, '_> {
    fn run(&self, group: &Group, part: &mut Part, blooms: &mut FxMap<NodeId, Bloom>) {
        let doc = self.doc;
        let mut cands = Vec::new();
        let mut stack: Vec<Frame> = Vec::new();
        for &root in &group.roots {
            let Some(top) = doc.parent(root) else {
                continue;
            };
            // Irmãos seguidos repartem a pilha (e a entrada do último).
            stack.truncate(1);
            if stack.first().map(|f| f.id) != Some(top) {
                stack.clear();
                stack.push(Frame {
                    id: top,
                    new: None,
                    dirty: self.forced.is_some_and(|f| f.dirty[top.index()]),
                    bloom: None,
                    last: None,
                });
            }
            for id in std::iter::once(root).chain(doc.descendants(root)) {
                let Some(el) = doc.element(id) else { continue };
                let parent = doc.parent(id);
                while stack.len() > 1 && stack.last().map(|f| f.id) != parent {
                    stack.pop();
                }
                let all = self.forced.is_none();
                let up = &stack[stack.len() - 1];
                if !all && !up.dirty && !self.forced.is_some_and(|f| f.force[id.index()]) {
                    stack.push(Frame {
                        id,
                        new: None,
                        dirty: false,
                        bloom: None,
                        last: None,
                    });
                    continue;
                }
                let anc_bloom = bloom_at(doc, &mut stack, blooms);
                let up = &stack[stack.len() - 1];
                let old_idx = self.styles.map[id.index()];
                let old = (old_idx != u32::MAX).then(|| &self.styles.table[old_idx as usize]);
                let (from_style, from_at, vars, raw) = match &up.new {
                    Some((s, at, v, r)) => (Some(&**s), Some(*at), v.as_ref(), r.as_ref()),
                    None => {
                        let i = self.styles.map[up.id.index()];
                        let known = i != u32::MAX;
                        (
                            known.then(|| &*self.styles.table[i as usize]),
                            known.then_some(At::Old(i)),
                            self.memo.vars.get(&up.id),
                            self.memo.raw.get(&up.id),
                        )
                    }
                };
                // Dentro de `display: none`: mesma entrada do pai.
                if let (Some(at), true) = (
                    from_at,
                    from_style.is_some_and(|s| s.display == Display::None),
                ) {
                    let style = self.entry(part, at);
                    let dirty = old != Some(&style);
                    if let Some(o) = old.filter(|_| dirty) {
                        part.changed.push((id, o.clone()));
                    }
                    part.out.push(Out {
                        id,
                        at,
                        vars: Some(None),
                        raw: Some(None),
                    });
                    stack.push(Frame {
                        id,
                        new: Some((style, at, None, None)),
                        dirty,
                        bloom: None,
                        last: None,
                    });
                    continue;
                }
                let from = Inherit {
                    style: from_style,
                    vars,
                    raw,
                    root_font: self.root_font,
                };
                part.computed += 1;
                let one = self.cascade.one(id, el, from, anc_bloom, &mut cands, &[]);
                let old_vars = self.memo.vars.get(&id);
                let vars_same = match old_vars {
                    Some(o) => crate::same_scope(o, &one.vars),
                    None => one.vars.is_empty(),
                };
                let new_vars = if vars_same {
                    old_vars.cloned()
                } else {
                    (!one.vars.is_empty()).then_some(one.vars)
                };
                let raw_same = self.memo.raw.get(&id) == one.raw.as_ref();
                let style_same = old.map(|o| &**o) == Some(&one.style);
                let up = &stack[stack.len() - 1];
                let (style, at) = if let Some(o) = old.filter(|_| style_same) {
                    (o.clone(), At::Old(old_idx))
                } else if let Some((s, at)) =
                    up.last.as_ref().filter(|(s, _)| all && **s == one.style)
                {
                    (s.clone(), *at)
                } else {
                    let s = Arc::new(one.style);
                    part.table.push(s.clone());
                    if let Some(o) = old {
                        part.changed.push((id, o.clone()));
                    }
                    (s, At::New(part.table.len() as u32 - 1))
                };
                part.out.push(Out {
                    id,
                    at,
                    vars: (!vars_same).then(|| new_vars.clone()),
                    raw: (!raw_same).then(|| one.raw.clone()),
                });
                if all {
                    if let Some(up) = stack.last_mut() {
                        up.last = Some((style.clone(), at));
                    }
                }
                stack.push(Frame {
                    id,
                    new: Some((style, at, new_vars, one.raw)),
                    dirty: !style_same || !vars_same || !raw_same,
                    bloom: None,
                    last: None,
                });
            }
        }
    }

    fn entry(&self, part: &Part, at: At) -> Arc<ComputedStyle> {
        match at {
            At::Old(i) => self.styles.table[i as usize].clone(),
            At::New(i) => part.table[i as usize].clone(),
        }
    }

    /// Quanto há para recalcular em `g` (por cima).
    fn work(&self, g: &Group) -> usize {
        let Some(f) = self.forced else {
            return g.elements;
        };
        let mut n = 0;
        for &r in &g.roots {
            let whole = self.doc.parent(r).is_some_and(|p| f.dirty[p.index()]);
            n += std::iter::once(r)
                .chain(self.doc.descendants(r))
                .filter(|&d| whole || f.force[d.index()])
                .count();
        }
        n
    }
}

/// Calcula os galhos de `plan` e junta em `styles` e `memo`; o tronco já está
/// lá. Devolve quem mudou (com o estilo antigo) e quantos foram calculados.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run(
    plan: &Plan,
    doc: &Document,
    cascade: &Cascade,
    styles: &mut Styles,
    memo: &mut StyleMemo,
    root_font: f32,
    forced: Option<Forced>,
) -> (Vec<(NodeId, Arc<ComputedStyle>)>, usize) {
    let base = Base {
        doc,
        cascade,
        styles: &*styles,
        memo: &*memo,
        root_font,
        forced,
    };
    let work: Vec<(&Group, usize)> = plan
        .groups
        .iter()
        .map(|g| (g, base.work(g)))
        .filter(|(_, n)| *n > 0)
        .collect();
    let total: usize = work.iter().map(|(_, n)| n).sum();
    let n = if forced_on() {
        3.min(work.len())
    } else if total < WORTH {
        1
    } else {
        threads().min(work.len()).min(1 + total / 200)
    };
    let next = AtomicUsize::new(0);
    // Cada parte com os grupos que pegou, para juntar em ordem.
    let drain = || {
        let mut parts: Vec<(usize, Part)> = Vec::new();
        let mut blooms = FxMap::default();
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some((g, _)) = work.get(i) else {
                return parts;
            };
            let mut part = Part::default();
            base.run(g, &mut part, &mut blooms);
            parts.push((i, part));
        }
    };
    let mut parts = Vec::with_capacity(work.len());
    if n <= 1 {
        parts = drain();
    } else {
        let ambient = crate::ambient::Ambient::here();
        std::thread::scope(|s| {
            let others: Vec<_> = (1..n)
                .map(|_| {
                    s.spawn(|| {
                        ambient.enter();
                        let _has = HasMemo::open();
                        let parts = drain();
                        (parts, crate::take_missing_fonts())
                    })
                })
                .collect();
            parts = drain();
            for h in others {
                let (more, fonts) = h.join().unwrap_or_else(|e| std::panic::resume_unwind(e));
                parts.extend(more);
                crate::units::note_missing(&fonts);
            }
        });
        parts.sort_by_key(|(i, _)| *i);
    }
    let mut changed = Vec::new();
    let mut computed = 0;
    for (_, part) in parts {
        let first = styles.table.len() as u32;
        styles.table.extend(part.table);
        for o in part.out {
            styles.map[o.id.index()] = match o.at {
                At::Old(i) => i,
                At::New(i) => first + i,
            };
            match o.vars {
                Some(Some(v)) => drop(memo.vars.insert(o.id, v)),
                Some(None) => drop(memo.vars.remove(&o.id)),
                None => {}
            }
            match o.raw {
                Some(Some(r)) => drop(memo.raw.insert(o.id, r)),
                Some(None) => drop(memo.raw.remove(&o.id)),
                None => {}
            }
        }
        changed.extend(part.changed);
        computed += part.computed;
    }
    (changed, computed)
}
