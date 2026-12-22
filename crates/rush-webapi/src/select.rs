//! `<select>`: o menu que a janela abre por cima da página, as teclas, e a
//! lista com as opções à vista (`multiple` ou `size`), em que o clique cai
//! na própria `<option>`.

use std::time::{Duration, Instant};

use rush_dom::NodeId;
use rush_ipc::PickerOption;
use rush_js::{Runtime, Value};
use rush_style::fields as shown;

use crate::dom::{self, options_of};
use crate::state::{with, State, Target};
use crate::Modifiers;

/// Letras digitadas com menos disto entre elas formam uma busca só.
const TYPING: Duration = Duration::from_millis(1000);
/// Opções além destas não vão para o menu.
const MAX_SHOWN: usize = rush_ipc::MAX_PICKER_OPTIONS;

/// O que a pessoa está fazendo num `<select>`.
#[derive(Default)]
pub(crate) struct SelectState {
    /// Busca por letras: o campo, o texto e a hora da última.
    typed: Option<(NodeId, String, Instant)>,
    /// Lista: onde a seleção por `Shift` começa e onde o teclado está.
    cursor: Option<(NodeId, NodeId, NodeId)>,
    /// Lista com o botão apertado e o que estava marcado antes.
    pressed: Option<(NodeId, Vec<NodeId>)>,
}

impl SelectState {
    pub(crate) fn pressing(&self) -> bool {
        self.pressed.is_some()
    }
}

/// O `<select>` que contém `n`, se ele não está desabilitado.
pub(crate) fn enabled_at(s: &State, n: NodeId) -> Option<NodeId> {
    let mut cur = Some(n);
    while let Some(c) = cur {
        if s.doc.is_tag(c, "select") {
            return (!shown::disabled(&s.doc, c)).then_some(c);
        }
        cur = s.doc.parent(c);
    }
    None
}

fn is_list(s: &State, id: NodeId) -> bool {
    s.doc.element(id).is_some_and(shown::is_list_box)
}

fn multiple(s: &State, id: NodeId) -> bool {
    s.doc
        .element(id)
        .is_some_and(|e| e.attr("multiple").is_some())
}

fn marked(s: &State, o: NodeId) -> bool {
    s.doc
        .element(o)
        .is_some_and(|e| e.attr("selected").is_some())
}

fn hidden(s: &State, o: NodeId) -> bool {
    s.doc.element(o).is_some_and(|e| e.attr("hidden").is_some())
}

/// As que se podem escolher.
fn choices(s: &State, id: NodeId) -> Vec<NodeId> {
    let mut v = options_of(s, id);
    v.retain(|&o| !shown::disabled(&s.doc, o) && !hidden(s, o));
    v
}

fn set_marked(rt: &mut Runtime, id: NodeId, want: impl Fn(NodeId) -> Option<bool>) {
    let change: Vec<(NodeId, bool)> = with(|s| {
        options_of(s, id)
            .into_iter()
            .filter_map(|o| Some((o, want(o)?)).filter(|(o, on)| marked(s, *o) != *on))
            .collect()
    });
    for (o, on) in change {
        if on {
            dom::set_attr(rt, o, "selected", "");
        } else {
            dom::remove_attr(rt, o, "selected");
        }
    }
}

fn tell(rt: &mut Runtime, id: NodeId) {
    dom::fire(rt, Target::Node(id), "input", true);
    dom::fire(rt, Target::Node(id), "change", true);
}

/// Escolhe só `o`, com os eventos se mudou.
fn choose(rt: &mut Runtime, id: NodeId, o: NodeId) {
    let was = with(|s| dom::selected_options(s, id));
    if was == [o] {
        return;
    }
    set_marked(rt, id, |x| Some(x == o));
    tell(rt, id);
}

// ------------------------------------------------------------------- menu

/// As linhas do menu: grupos e opções, na ordem da página.
pub(crate) fn menu_of(s: &State, id: NodeId) -> Vec<PickerOption> {
    let current = dom::selected_options(s, id);
    let text = |t: String| t.chars().take(120).collect::<String>();
    let row = |o: NodeId, inside: bool| PickerOption {
        id: o.0,
        label: text(shown::option_label(&s.doc, o)),
        disabled: shown::disabled(&s.doc, o),
        selected: current.contains(&o),
        group: false,
        inside,
    };
    let mut out = Vec::new();
    for c in s.doc.children(id) {
        if out.len() >= MAX_SHOWN || hidden(s, c) {
            continue;
        }
        if s.doc.is_tag(c, "option") {
            out.push(row(c, false));
        } else if s.doc.is_tag(c, "optgroup") {
            let label = s.doc.element(c).and_then(|e| e.attr("label"));
            out.push(PickerOption {
                id: c.0,
                label: text(label.unwrap_or("").to_string()),
                disabled: true,
                selected: false,
                group: true,
                inside: false,
            });
            let kids = s.doc.children(c);
            out.extend(
                kids.filter(|&o| s.doc.is_tag(o, "option") && !hidden(s, o))
                    .map(|o| row(o, true)),
            );
        }
    }
    out.truncate(MAX_SHOWN);
    out
}

/// A opção escolhida no menu.
pub(crate) fn picked(rt: &mut Runtime, id: NodeId, value: &str) {
    let o = with(|s| {
        let o = NodeId(value.parse().ok()?);
        choices(s, id).contains(&o).then_some(o)
    });
    if let Some(o) = o {
        choose(rt, id, o);
    }
}

// ------------------------------------------------------------------ mouse

/// Botão apertado em `target`, dentro do `<select>` `id`.
pub(crate) fn press(rt: &mut Runtime, id: NodeId, target: NodeId, mods: Modifiers) {
    if !with(|s| is_list(s, id)) {
        with(|s| crate::fields::ask_picker(s, id));
        return;
    }
    let hit = with(|s| {
        let o = std::iter::successors(Some(target), |&n| s.doc.parent(n))
            .take_while(|&n| n != id)
            .find(|&n| s.doc.is_tag(n, "option"))?;
        let before = options_of(s, id);
        let before = before.into_iter().filter(|&o| marked(s, o)).collect();
        s.select.pressed = Some((id, before));
        choices(s, id).contains(&o).then_some(o)
    });
    let Some(o) = hit else { return };
    let many = with(|s| multiple(s, id));
    if many && mods.ctrl {
        let on = with(|s| marked(s, o));
        set_marked(rt, id, |x| (x == o).then_some(!on));
        with(|s| s.select.cursor = Some((id, o, o)));
    } else {
        point(rt, id, o, many && mods.shift);
    }
}

/// Botão solto: agora a página sabe do que mudou na lista.
pub(crate) fn release(rt: &mut Runtime) {
    let changed = with(|s| {
        let (id, before) = s.select.pressed.take()?;
        let now = options_of(s, id).into_iter().filter(|&o| marked(s, o));
        (now.collect::<Vec<_>>() != before).then_some(id)
    });
    if let Some(id) = changed {
        tell(rt, id);
    }
}

/// Numa lista, marca `o`; com `extend`, tudo entre o começo e `o`.
fn point(rt: &mut Runtime, id: NodeId, o: NodeId, extend: bool) {
    let (anchor, all) = with(|s| {
        let all = choices(s, id);
        let old = s.select.cursor.filter(|c| c.0 == id && all.contains(&c.1));
        let first = all.iter().copied().find(|&x| marked(s, x));
        let anchor = if extend {
            old.map(|c| c.1).or(first).unwrap_or(o)
        } else {
            o
        };
        s.select.cursor = Some((id, anchor, o));
        (anchor, all)
    });
    let at = |n: NodeId| all.iter().position(|&x| x == n).unwrap_or(0);
    let (a, b) = (at(anchor).min(at(o)), at(anchor).max(at(o)));
    set_marked(rt, id, |x| {
        Some(
            all.iter()
                .position(|&y| y == x)
                .is_some_and(|i| (a..=b).contains(&i)),
        )
    });
    with(|s| crate::geom::reveal(s, id, o));
}

// ---------------------------------------------------------------- teclado

/// Tecla num `<select>` com foco. `true`: usada aqui.
pub(crate) fn key(rt: &mut Runtime, id: NodeId, key: &str, mods: Modifiers) -> bool {
    let (list, all, at) = with(|s| {
        let all = choices(s, id);
        let list = is_list(s, id);
        let cursor = s.select.cursor.filter(|c| list && c.0 == id).map(|c| c.2);
        let now = cursor.or_else(|| dom::selected_options(s, id).last().copied());
        let at = now.and_then(|n| all.iter().position(|&x| x == n));
        (list, all, at)
    });
    let menu = matches!(key, "F4") || matches!(key, "ArrowDown" | "ArrowUp") && mods.alt;
    let typing = with(|s| {
        let t = s.select.typed.as_ref();
        t.is_some_and(|(n, _, t)| *n == id && t.elapsed() < TYPING)
    });
    if !list && (menu || key == " " && !typing) {
        with(|s| crate::fields::ask_picker(s, id));
        return true;
    }
    if mods.alt || all.is_empty() {
        return false;
    }
    let last = all.len() - 1;
    let to = match key {
        "ArrowDown" | "ArrowRight" => at.map_or(0, |i| (i + 1).min(last)),
        "ArrowUp" | "ArrowLeft" => at.map_or(last, |i| i.saturating_sub(1)),
        "Home" | "PageUp" if key == "Home" || !list => 0,
        "End" | "PageDown" if key == "End" || !list => last,
        "PageUp" => at.unwrap_or(0).saturating_sub(page(id)),
        "PageDown" => (at.unwrap_or(0) + page(id)).min(last),
        "a" | "A" if mods.ctrl && list && with(|s| multiple(s, id)) => {
            let before = with(|s| dom::selected_options(s, id).len());
            set_marked(rt, id, |x| all.contains(&x).then_some(true));
            if before != all.len() {
                tell(rt, id);
            }
            return true;
        }
        k if !mods.ctrl && k.chars().count() == 1 => {
            let Some(i) = with(|s| typed(s, id, k, &all, at)) else {
                return true;
            };
            i
        }
        _ => return false,
    };
    if !list {
        choose(rt, id, all[to]);
        return true;
    }
    let before = with(|s| dom::selected_options(s, id));
    let extend = mods.shift && with(|s| multiple(s, id));
    point(rt, id, all[to], extend);
    if with(|s| dom::selected_options(s, id)) != before {
        tell(rt, id);
    }
    true
}

/// Linhas que uma página da lista anda.
fn page(id: NodeId) -> usize {
    with(|s| {
        let rows = s.doc.element(id).map_or(4, shown::list_rows);
        rows.saturating_sub(1).max(1) as usize
    })
}

/// Busca pelas letras digitadas: a próxima opção que começa assim. A mesma
/// letra repetida anda entre as que começam com ela.
fn typed(s: &mut State, id: NodeId, k: &str, all: &[NodeId], at: Option<usize>) -> Option<usize> {
    let now = Instant::now();
    let mut text = match s.select.typed.take() {
        Some((n, t, when)) if n == id && now - when < TYPING => t,
        _ => String::new(),
    };
    text.push_str(&k.to_lowercase());
    let first = text.chars().next()?;
    let same = text.chars().all(|c| c == first);
    let want = if same {
        first.to_string()
    } else {
        text.clone()
    };
    s.select.typed = Some((id, text, now));
    let from = at.map_or(0, |i| if same { i + 1 } else { i });
    (0..all.len()).map(|d| (from + d) % all.len()).find(|&i| {
        let label = shown::option_label(&s.doc, all[i]);
        label.to_lowercase().starts_with(&want)
    })
}

/// `isDisabled(el)`: por ele, pelo grupo ou pelo `<fieldset>`.
pub(crate) fn js_disabled(rt: &mut Runtime, _: Value, args: &[Value]) -> Result<Value, Value> {
    let id = dom::node_arg(rt, args, 0)?;
    Ok(Value::Bool(with(|s| shown::disabled(&s.doc, id))))
}
