//! Limites dos `Range`: ficam aqui para acompanhar as mutações da árvore
//! (DOM §5.5). A parte de cima (`dom.js`) guarda só o número de cada um.

use std::cmp::Ordering;

use rush_dom::NodeId;
use rush_js::embed as E;
use rush_js::{Runtime, Value};

use crate::dom::{arg, num_arg, R};
use crate::state::{with, State};
use crate::wrap::{this_node, wrap};

pub(crate) type Point = (NodeId, u32);

pub(crate) struct Range {
    id: u32,
    start: Point,
    end: Point,
    /// Objeto JS (referência fraca), para esquecer os que morreram.
    obj: u32,
}

#[derive(Default)]
pub(crate) struct Ranges {
    list: Vec<Range>,
    next: u32,
    purge_at: usize,
}

impl Ranges {
    pub fn nodes(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.list.iter().flat_map(|r| [r.start.0, r.end.0])
    }

    /// Começo e fim do `Range` de número `id`.
    pub fn get(&self, id: u32) -> Option<(Point, Point)> {
        let i = self.list.binary_search_by_key(&id, |r| r.id).ok()?;
        Some((self.list[i].start, self.list[i].end))
    }

    fn points(&mut self) -> impl Iterator<Item = &mut Point> {
        self.list
            .iter_mut()
            .flat_map(|r| [&mut r.start, &mut r.end])
    }
}

/// Esquece os `Range` cujo objeto já foi coletado.
pub(crate) fn purge(rt: &mut Runtime) {
    let list = with(|s| std::mem::take(&mut s.ranges.list));
    let mut keep = Vec::with_capacity(list.len());
    for r in list {
        let alive = E::object_from_index(rt, r.obj).is_some_and(|v| {
            rt.get(v, "__r")
                .is_ok_and(|n| n.as_number() == Some(r.id as f64))
        });
        if alive {
            keep.push(r);
        }
    }
    with(|s| {
        s.ranges.purge_at = (keep.len() * 2).max(256);
        s.ranges.list = keep;
    });
}

fn index(s: &State, n: NodeId) -> u32 {
    let mut i = 0;
    let mut cur = s.doc.prev_sibling(n);
    while let Some(p) = cur {
        i += 1;
        cur = s.doc.prev_sibling(p);
    }
    i
}

/// `count` nós entraram em `parent` a partir de `first`.
pub(crate) fn inserted(s: &mut State, parent: NodeId, first: NodeId, count: u32) {
    if s.ranges.list.is_empty() {
        return;
    }
    let at = index(s, first);
    for p in s.ranges.points() {
        if p.0 == parent && p.1 > at {
            p.1 += count;
        }
    }
}

/// `node` vai sair do pai.
pub(crate) fn removing(s: &mut State, node: NodeId) {
    if s.ranges.list.is_empty() {
        return;
    }
    let Some(parent) = s.doc.parent(node) else {
        return;
    };
    let at = index(s, node);
    let doc = &s.doc;
    for p in s.ranges.points() {
        if p.0 == parent {
            if p.1 > at {
                p.1 -= 1;
            }
        } else if doc.contains(node, p.0) {
            *p = (parent, at);
        }
    }
}

/// O texto de `node` trocou `count` unidades a partir de `off` por `len`.
pub(crate) fn data_changed(s: &mut State, node: NodeId, off: u32, count: u32, len: u32) {
    for p in s.ranges.points() {
        if p.0 == node && p.1 > off {
            p.1 = if p.1 <= off + count {
                off
            } else {
                p.1 + len - count
            };
        }
    }
}

/// `splitText`: o pedaço depois de `off` foi para `new`.
pub(crate) fn split(s: &mut State, node: NodeId, off: u32, new: NodeId) {
    for p in s.ranges.points() {
        if p.0 == node && p.1 > off {
            *p = (new, p.1 - off);
        }
    }
}

/// `a` vem depois de `b` no documento.
pub(crate) fn is_after(s: &State, a: Point, b: Point) -> bool {
    compare(s, a, b) == Some(Ordering::Greater)
}

/// Ordem de dois pontos; `None` em árvores diferentes.
fn compare(s: &State, a: Point, b: Point) -> Option<Ordering> {
    if a.0 == b.0 {
        return Some(a.1.cmp(&b.1));
    }
    let d = &s.doc;
    let path = |mut n: NodeId| {
        let mut v = vec![n];
        while let Some(p) = d.parent(n) {
            v.push(p);
            n = p;
        }
        v.reverse();
        v
    };
    let (pa, pb) = (path(a.0), path(b.0));
    if pa[0] != pb[0] {
        return None;
    }
    let same = pa.iter().zip(&pb).take_while(|(x, y)| x == y).count();
    Some(match (pa.get(same), pb.get(same)) {
        // `b` está dentro do filho `x` de `a`.
        (None, Some(&x)) => {
            if a.1 <= index(s, x) {
                Ordering::Less
            } else {
                Ordering::Greater
            }
        }
        (Some(&x), None) => {
            if b.1 <= index(s, x) {
                Ordering::Greater
            } else {
                Ordering::Less
            }
        }
        (Some(&x), Some(&y)) => index(s, x).cmp(&index(s, y)),
        (None, None) => Ordering::Equal,
    })
}

fn range_new(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let obj = E::object_index(arg(args, 0)).unwrap_or(0);
    let node = this_node(rt, arg(args, 1))?;
    if with(|s| s.ranges.list.len() >= s.ranges.purge_at.max(256)) {
        purge(rt);
    }
    let id = with(|s| {
        s.ranges.next += 1;
        let id = s.ranges.next;
        s.ranges.list.push(Range {
            id,
            start: (node, 0),
            end: (node, 0),
            obj,
        });
        id
    });
    Ok(Value::Number(id as f64))
}

fn range_get(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = num_arg(rt, args, 0)? as u32;
    let Some((a, b)) = with(|s| s.ranges.get(id)) else {
        return Err(rt.type_error("Illegal invocation"));
    };
    let (x, y) = (wrap(rt, a.0), wrap(rt, b.0));
    Ok(rt.new_array(&[x, Value::Number(a.1 as f64), y, Value::Number(b.1 as f64)]))
}

fn point(rt: &mut Runtime, args: &[Value], i: usize) -> Result<Point, Value> {
    let n = this_node(rt, arg(args, i))?;
    Ok((n, num_arg(rt, args, i + 1)?.max(0.0) as u32))
}

fn range_set(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = num_arg(rt, args, 0)? as u32;
    let a = point(rt, args, 1)?;
    let b = point(rt, args, 3)?;
    with(|s| {
        if let Ok(i) = s.ranges.list.binary_search_by_key(&id, |r| r.id) {
            let r = &mut s.ranges.list[i];
            r.start = a;
            r.end = b;
        }
    });
    Ok(Value::Undefined)
}

fn cmp_points(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let a = point(rt, args, 0)?;
    let b = point(rt, args, 2)?;
    Ok(match with(|s| compare(s, a, b)) {
        None => Value::Null,
        Some(o) => Value::Number(o as i32 as f64),
    })
}

fn node_index(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let n = this_node(rt, arg(args, 0))?;
    Ok(Value::Number(with(|s| index(s, n)) as f64))
}

pub(crate) fn install(rt: &mut Runtime, n: Value) {
    for (name, f, len) in [
        ("rangeNew", range_new as rush_js::NativeFn, 2),
        ("rangeGet", range_get, 1),
        ("rangeSet", range_set, 5),
        ("cmpPoints", cmp_points, 4),
        ("nodeIndex", node_index, 1),
    ] {
        rt.define_function(n, name, f, len);
    }
}
