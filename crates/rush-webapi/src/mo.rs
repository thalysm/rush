//! `MutationObserver`: registros feitos em [`crate::dom::record`] e entregues
//! numa microtarefa da fila do `rush-js` (a mesma das promises), como manda
//! a especificação.

use rush_js::{Runtime, Value};

use crate::dom::{arg, call_hook, num_arg, rt_bool, to_str, R};
use crate::state::{with, MutationRec, ObserveOpts, ObserverReg};
use crate::wrap::{node_list, node_of, wrap_opt};

/// Põe a entrega na fila de microtarefas, se houver registro novo.
pub(crate) fn sched(rt: &mut Runtime) {
    if with(|s| std::mem::take(&mut s.mutation_queue_needed)) {
        let f = rt.new_function("deliverMutations", deliver, 0);
        rt.queue_microtask(f);
    }
}

fn record_value(rt: &mut Runtime, r: &MutationRec) -> Value {
    let kind = rt.new_string(r.kind);
    let target = wrap_opt(rt, Some(r.target));
    let added = node_list(rt, &r.added);
    let removed = node_list(rt, &r.removed);
    let prev = wrap_opt(rt, r.prev);
    let next = wrap_opt(rt, r.next);
    let attr = match &r.attr {
        Some(a) => rt.new_string(a),
        None => Value::Null,
    };
    let old = match &r.old {
        Some(o) => rt.new_string(o),
        None => Value::Null,
    };
    rt.new_array(&[kind, target, added, removed, prev, next, attr, old])
}

fn records_value(rt: &mut Runtime, recs: &[MutationRec]) -> Value {
    let vals: Vec<Value> = recs.iter().map(|r| record_value(rt, r)).collect();
    rt.new_array(&vals)
}

/// Microtarefa: entrega as filas de todos os observadores, na ordem de
/// criação.
fn deliver(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    let mut queues: Vec<(u32, Vec<MutationRec>)> = with(|s| {
        s.mutation_notify_pending = false;
        s.mutation_queues.drain().collect()
    });
    queues.sort_by_key(|q| q.0);
    for (id, recs) in queues {
        if recs.is_empty() {
            continue;
        }
        let list = records_value(rt, &recs);
        call_hook(rt, "moDeliver", &[Value::Number(id as f64), list]);
    }
    crate::nodes::signal_slots(rt);
    Ok(Value::Undefined)
}

fn opt_bool(rt: &mut Runtime, o: Value, k: &str) -> Result<Option<bool>, Value> {
    let v = rt.get(o, k).map_err(|e| e.value)?;
    Ok((!v.is_undefined()).then(|| rt_bool(rt, v)))
}

/// `N.moObserve(id, alvo, opções)`.
pub(crate) fn observe(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = num_arg(rt, args, 0)? as u32;
    let Some(target) = node_of(rt, arg(args, 1)) else {
        return Err(rt.type_error(
            "Failed to execute 'observe' on 'MutationObserver': parameter 1 is not of type 'Node'.",
        ));
    };
    let o = arg(args, 2);
    let mut opts = ObserveOpts::default();
    if o.is_object() {
        let child = opt_bool(rt, o, "childList")?;
        let mut attrs = opt_bool(rt, o, "attributes")?;
        let mut cdata = opt_bool(rt, o, "characterData")?;
        let attr_old = opt_bool(rt, o, "attributeOldValue")?;
        let cdata_old = opt_bool(rt, o, "characterDataOldValue")?;
        let filter_v = rt.get(o, "attributeFilter").map_err(|e| e.value)?;
        let filter = if filter_v.is_object() {
            let items = rush_js::embed::array_values(rt, filter_v);
            let mut f = Vec::with_capacity(items.len());
            for v in items {
                f.push(to_str(rt, v)?);
            }
            Some(f)
        } else {
            None
        };
        if attrs.is_none() && (attr_old.is_some() || filter.is_some()) {
            attrs = Some(true);
        }
        if cdata.is_none() && cdata_old.is_some() {
            cdata = Some(true);
        }
        opts = ObserveOpts {
            child_list: child.unwrap_or(false),
            attributes: attrs.unwrap_or(false),
            character_data: cdata.unwrap_or(false),
            subtree: opt_bool(rt, o, "subtree")?.unwrap_or(false),
            attr_old: attr_old.unwrap_or(false),
            cdata_old: cdata_old.unwrap_or(false),
            filter,
        };
    }
    if !(opts.child_list || opts.attributes || opts.character_data) {
        return Err(rt.type_error(
            "Failed to execute 'observe' on 'MutationObserver': The options object must set at least one of 'attributes', 'characterData', or 'childList' to true.",
        ));
    }
    with(|s| {
        match s
            .mutation_regs
            .iter_mut()
            .find(|r| r.observer == id && r.target == target)
        {
            Some(r) => r.opts = opts,
            None => s.mutation_regs.push(ObserverReg {
                observer: id,
                target,
                opts,
            }),
        }
    });
    Ok(Value::Undefined)
}

/// `N.moDisconnect(id)`.
pub(crate) fn disconnect(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = num_arg(rt, args, 0)? as u32;
    with(|s| {
        s.mutation_regs.retain(|r| r.observer != id);
        s.mutation_queues.remove(&id);
    });
    Ok(Value::Undefined)
}

/// `N.moTake(id)`: `takeRecords()`.
pub(crate) fn take_records(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = num_arg(rt, args, 0)? as u32;
    let recs = with(|s| s.mutation_queues.remove(&id).unwrap_or_default());
    Ok(records_value(rt, &recs))
}
