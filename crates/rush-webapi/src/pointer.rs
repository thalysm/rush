//! O ponteiro entre um evento e outro: botões apertados, cliques seguidos,
//! onde cada botão desceu e quem segurou o ponteiro (`setPointerCapture`).

use std::time::{Duration, Instant};

use rush_dom::NodeId;
use rush_js::{Runtime, Value};

use crate::dom::{arg, R};
use crate::state::{with, State};
use crate::Modifiers;

/// Dois cliques seguidos: até este tempo e esta distância um do outro.
const REPEAT_TIME: Duration = Duration::from_millis(500);
const REPEAT_PX: f32 = 4.0;

struct Click {
    at: Instant,
    x: f32,
    y: f32,
    button: u8,
    /// 1, 2 ou 3; o quarto recomeça em 1.
    count: u8,
}

#[derive(Default)]
pub(crate) struct Pointer {
    /// Botões apertados, como em `MouseEvent.buttons`.
    pub buttons: u8,
    last: Option<(f32, f32)>,
    /// `movementX`/`movementY` do movimento em curso.
    pub delta: (f32, f32),
    /// `relatedTarget` dos eventos de entrada e saída em curso.
    pub related: Option<NodeId>,
    /// O elemento em que cada botão desceu, com os ancestrais: se ele sair do
    /// documento, o clique é do pai.
    down: [Vec<NodeId>; 5],
    click: Option<Click>,
    /// Quem recebe os eventos, e quem passará a receber no próximo (os
    /// `gotpointercapture`/`lostpointercapture` saem na troca).
    held: Option<NodeId>,
    wanted: Option<NodeId>,
    /// A página cancelou o `pointerdown`: os `mouse*` de compatibilidade não
    /// saem até soltar.
    pub muted: bool,
}

/// O bit de `MouseEvent.buttons` do botão `b` de `MouseEvent.button` (a
/// ordem não é a mesma).
fn bit(b: u8) -> u8 {
    [1, 4, 2, 8, 16][usize::from(b)]
}

impl Pointer {
    /// O ponteiro está em (x, y). `false`: já estava, foi a página que mudou
    /// debaixo dele, e isso não é um `mousemove` (os menus de hover medem a
    /// velocidade por ele e fechariam sozinhos).
    pub fn moved(&mut self, x: f32, y: f32) -> bool {
        let old = self.last.replace((x, y));
        let (lx, ly) = old.unwrap_or((x, y));
        self.delta = (x - lx, y - ly);
        old != Some((x, y))
    }

    /// `detail`: quantos cliques seguidos.
    pub fn count(&self) -> u8 {
        self.click.as_ref().map_or(0, |c| c.count)
    }

    /// O sistema levou o ponteiro (começou um arrasto): nenhum botão está
    /// apertado, e o que desceu não vira clique.
    pub fn abandon(&mut self) {
        self.buttons = 0;
        self.muted = false;
        self.click = None;
        for chain in &mut self.down {
            chain.clear();
        }
    }

    pub fn forget(&mut self, id: NodeId) {
        for chain in &mut self.down {
            chain.retain(|n| *n != id);
        }
        for held in [&mut self.held, &mut self.wanted] {
            held.take_if(|n| *n == id);
        }
    }
}

/// O botão `b` desceu em `target`. `true` se é o primeiro (`pointerdown`; os
/// outros são `pointermove`, como manda o Pointer Events).
pub(crate) fn pressed(s: &mut State, target: NodeId, b: u8, (x, y): (f32, f32)) -> bool {
    let mut chain = Vec::new();
    let mut cur = Some(target);
    while let Some(n) = cur {
        chain.push(n);
        cur = s.doc.flat_parent(n);
    }
    let p = &mut s.pointer;
    // Se o soltar anterior não chegou (saiu da janela), começa de novo.
    p.buttons &= !bit(b);
    let first = p.buttons == 0;
    p.buttons |= bit(b);
    p.down[usize::from(b)] = chain;
    p.delta = (0.0, 0.0);
    p.last = Some((x, y));
    let now = Instant::now();
    let count = match &p.click {
        Some(c)
            if c.button == b
                && now.duration_since(c.at) <= REPEAT_TIME
                && (c.x - x).abs() <= REPEAT_PX
                && (c.y - y).abs() <= REPEAT_PX =>
        {
            c.count % 3 + 1
        }
        _ => 1,
    };
    p.click = Some(Click {
        at: now,
        x,
        y,
        button: b,
        count,
    });
    if first {
        p.muted = false;
    }
    first
}

/// O botão `b` subiu. `true` se era o último.
pub(crate) fn lifted(s: &mut State, b: u8) -> bool {
    let p = &mut s.pointer;
    p.buttons &= !bit(b);
    p.delta = (0.0, 0.0);
    p.buttons == 0
}

/// Alvo do clique do botão `b`, solto em `up`: o ancestral comum mais
/// próximo de onde desceu e onde subiu.
pub(crate) fn click_target(s: &mut State, b: u8, up: NodeId) -> Option<NodeId> {
    let chain = std::mem::take(&mut s.pointer.down[usize::from(b)]);
    let mut above = Vec::new();
    let mut cur = Some(up);
    while let Some(n) = cur {
        above.push(n);
        cur = s.doc.flat_parent(n);
    }
    chain
        .into_iter()
        .find(|n| above.contains(n))
        .filter(|n| s.doc.element(*n).is_some())
}

/// Quem segura o ponteiro agora.
pub(crate) fn held(s: &State) -> Option<NodeId> {
    s.pointer.held.filter(|&n| s.doc.is_connected(n))
}

/// Efetiva a captura pedida, avisando quem perde e quem ganha.
pub(crate) fn settle(rt: &mut Runtime, x: f32, y: f32, mods: Modifiers) {
    let change = with(|s| {
        let wanted = s.pointer.wanted.filter(|&n| s.doc.is_connected(n));
        s.pointer.wanted = wanted;
        let old = std::mem::replace(&mut s.pointer.held, wanted);
        // Quem saiu do documento não ouve mais: o aviso é do documento.
        let old_to = old.map(|n| {
            if s.doc.is_connected(n) {
                n
            } else {
                NodeId::ROOT
            }
        });
        (old != wanted).then_some((old_to, wanted))
    });
    let Some((old, new)) = change else { return };
    let pairs = [(old, "lostpointercapture"), (new, "gotpointercapture")];
    for (node, kind) in pairs {
        if let Some(n) = node {
            crate::mouse_event(rt, "PointerEvent", n, kind, x, y, 0, mods, true, false);
        }
    }
}

/// Fim do gesto: a captura acaba com o último botão.
pub(crate) fn release_all(rt: &mut Runtime, x: f32, y: f32, mods: Modifiers) {
    with(|s| s.pointer.wanted = None);
    settle(rt, x, y, mods);
}

/// Campos do evento que dependem do estado do ponteiro.
pub(crate) fn fill(rt: &mut Runtime, init: Value, class: &str, kind: &str, button: u8) {
    let (buttons, delta, related, count) = with(|s| {
        let p = &s.pointer;
        (p.buttons, p.delta, p.related, p.count())
    });
    let pointer = class == "PointerEvent";
    // Os `pointer*` que não são de botão dizem -1.
    let no_button = matches!(
        kind,
        "pointerover" | "pointerout" | "pointerenter" | "pointerleave"
    ) || kind.ends_with("pointercapture")
        || kind == "pointermove" && button == NONE;
    let button = match button {
        _ if no_button => -1.0,
        NONE => 0.0,
        b => f64::from(b),
    };
    let detail = match kind {
        "mousedown" | "mouseup" | "click" | "auxclick" | "dblclick" => count,
        _ => 0,
    };
    let mut set = |k: &str, v: f64| {
        let _ = rt.set(init, k, Value::Number(v));
    };
    set("button", button);
    set("buttons", f64::from(buttons));
    set("detail", f64::from(detail));
    set("movementX", f64::from(delta.0));
    set("movementY", f64::from(delta.1));
    if pointer && kind.starts_with("pointer") && buttons != 0 {
        set("pressure", 0.5);
    }
    if let Some(n) = related {
        let v = crate::wrap::wrap(rt, n);
        let _ = rt.set(init, "relatedTarget", v);
    }
}

/// `button` de um evento que não é de botão.
pub(crate) const NONE: u8 = u8::MAX;

/// `N.pointerCapture(el)`: vale do próximo evento em diante. Sem botão
/// apertado não faz nada (Pointer Events).
pub(crate) fn capture(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = crate::wrap::this_node(rt, arg(args, 0))?;
    with(|s| {
        if s.pointer.buttons != 0 {
            s.pointer.wanted = Some(id);
        }
    });
    Ok(Value::Undefined)
}

/// `N.pointerRelease(el)`.
pub(crate) fn release(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = crate::wrap::this_node(rt, arg(args, 0))?;
    with(|s| s.pointer.wanted.take_if(|n| *n == id));
    Ok(Value::Undefined)
}

/// `N.pointerHeld(el)`.
pub(crate) fn has(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = crate::wrap::this_node(rt, arg(args, 0))?;
    Ok(Value::Bool(with(|s| s.pointer.wanted == Some(id))))
}
