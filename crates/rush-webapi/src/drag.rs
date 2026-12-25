//! Arrastar e soltar do lado da página: o que a pessoa pega, e o que cada
//! elemento responde a quem passa por cima. Os eventos e os dados ficam em
//! drag.js; quem conduz, no navegador.

use rush_dom::NodeId;
use rush_engine::Page;
use rush_js::{Runtime, Value};

use crate::dom::{self, arg, call_hook, R};
use crate::state::{with, PickedFileData, State};
use crate::wrap::{node_of, this_node, wrap};
use crate::{checkpoint, edit, fields, pointer, scripts, Modifiers, WebRuntime};

/// Quanto o ponteiro anda até virar um arrasto, em px CSS (os do Chrome): um
/// link espera mais, para a mão que treme não perder o clique.
const START: f32 = 3.0;
const START_IMAGE: f32 = 5.0;
const START_LINK: f32 = 40.0;

#[derive(Clone, Copy, PartialEq)]
enum What {
    /// O que está selecionado.
    Text,
    Node(NodeId),
}

struct Armed {
    what: What,
    target: NodeId,
    x: f32,
    y: f32,
    far: f32,
}

/// O botão desceu em algo que se arrasta.
#[derive(Default)]
pub(crate) struct Drag {
    armed: Option<Armed>,
    /// Quem embute viu que o botão desce no texto que selecionou.
    on_selection: bool,
}

/// O começo de um arrasto.
#[derive(Debug, Default)]
pub struct DragStart {
    /// `(tipo, texto)`.
    pub items: Vec<(String, String)>,
    /// Os bits de `effectAllowed` (ver `rush_ipc::Effects`).
    pub allowed: u8,
    /// O que aparece junto do ponteiro.
    pub image: DragPicture,
}

#[derive(Debug, Default, PartialEq)]
pub enum DragPicture {
    /// O texto selecionado.
    #[default]
    Text,
    /// O elemento que está sendo levado.
    Source(NodeId),
    /// `setDragImage(elemento, x, y)`.
    Given(NodeId, i32, i32),
}

/// Um item antes de soltar: `(é arquivo, tipo)`.
pub type DragItem = (bool, String);

/// O que um elemento respondeu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragReply {
    Unwanted,
    Refused,
    /// Um bit de `rush_ipc::Effects`.
    Take(u8),
}

/// Tudo o que chega no `drop`.
#[derive(Default)]
pub struct DragContent {
    pub items: Vec<(String, String)>,
    pub files: Vec<PickedFileData>,
}

impl Drag {
    /// O botão desceu num controle que segue o ponteiro (a linha do tempo de
    /// um vídeo): mexer nele não arrasta o cartão em volta.
    pub fn disarm(&mut self) {
        self.armed = None;
    }

    pub fn forget(&mut self, id: NodeId) {
        let has = |a: &Armed| a.target == id || a.what == What::Node(id);
        self.armed.take_if(|a| has(a));
    }
}

fn is_field(s: &State, id: NodeId) -> bool {
    s.doc.is_tag(id, "textarea")
        || s.doc.is_tag(id, "input") && dom::is_text_input_type(&dom::input_type(s, id))
}

/// O que se arrasta a partir de `target`.
fn source_at(s: &State, target: NodeId, on_selection: bool) -> Option<(What, f32)> {
    let text = on_selection.then_some((What::Text, START));
    if is_field(s, target) {
        return text.filter(|_| dom::input_type(s, target) != "password");
    }
    if matches!(s.doc.tag(target), Some("input" | "select" | "option")) {
        // Os controles usam o ponteiro para outra coisa.
        return None;
    }
    let editable = edit::host_of(&s.doc, target).is_some();
    let mut cur = Some(target);
    while let Some(n) = cur {
        cur = s.doc.flat_parent(n);
        let Some(e) = s.doc.element(n) else { continue };
        let on = e.attr("draggable").map(|v| v.trim().to_ascii_lowercase());
        let own = match &*e.tag {
            "img" if e.attr("src").is_some() || e.attr("srcset").is_some() => START_IMAGE,
            "a" if e.attr("href").is_some() && !editable => START_LINK,
            _ => 0.0,
        };
        match on.as_deref() {
            Some("true") => return Some((What::Node(n), if own > 0.0 { own } else { START })),
            Some("false") => {}
            _ if own > 0.0 => return text.or(Some((What::Node(n), own))),
            _ => {}
        }
    }
    text
}

fn bits(m: Modifiers) -> Value {
    let on = |b: bool, v: u8| if b { v } else { 0 };
    let v = on(m.ctrl, 1) | on(m.shift, 2) | on(m.alt, 4) | on(m.meta, 8);
    Value::Number(f64::from(v))
}

fn num(v: f32) -> Value {
    Value::Number(f64::from(v))
}

/// O botão esquerdo desceu e a página não cancelou. `true`: o ponto está no
/// texto selecionado, e mexer nele fica para quando soltar.
pub(crate) fn press(rt: &mut Runtime, target: NodeId, (x, y): (f32, f32)) -> bool {
    let outside = with(|s| std::mem::take(&mut s.drag.on_selection));
    let inside = outside
        || if with(|s| is_field(s, target)) {
            with(|s| s.focused == Some(target) && fields::on_selection(s, target, (x, y)))
        } else {
            edit::on_selection(rt, target, (x, y))
        };
    with(|s| {
        let found = source_at(s, target, inside);
        let text = found.is_some_and(|f| f.0 == What::Text);
        s.drag.armed = found.map(|(what, far)| Armed {
            what,
            target,
            x,
            y,
            far,
        });
        text
    })
}

/// O botão subiu sem arrastar: o clique na seleção vale agora.
pub(crate) fn lifted(rt: &mut Runtime, at: (f32, f32), mods: Modifiers) {
    let Some(a) = with(|s| s.drag.armed.take()) else {
        return;
    };
    let alive = with(|s| s.doc.is_connected(a.target));
    if a.what != What::Text || !alive {
        return;
    }
    if with(|s| is_field(s, a.target)) {
        fields::press(rt, a.target, at, mods, false);
        with(|s| s.drag_field = None);
    } else if let Some(root) = with(|s| edit::host_of(&s.doc, a.target)) {
        edit::press(rt, root, at, mods);
        with(edit::release);
    }
}

/// Os eventos de ponteiro acabam quando o arrasto começa.
fn hand_over(rt: &mut Runtime, (x, y): (f32, f32), mods: Modifiers) {
    let at = with(|s| {
        s.drag_field = None;
        edit::release(s);
        s.active_range = None;
        let to = pointer::held(s).or(s.hover);
        s.pointer.abandon();
        to.filter(|n| s.doc.is_connected(*n))
    });
    if let Some(n) = at {
        for (kind, bubbles) in [
            ("pointercancel", true),
            ("pointerout", true),
            ("pointerleave", false),
        ] {
            let no = pointer::NONE;
            crate::mouse_event(rt, "PointerEvent", n, kind, x, y, no, mods, bubbles, false);
        }
    }
    pointer::release_all(rt, x, y, mods);
    with(|s| s.hover = None);
}

fn start(rt: &mut Runtime, a: &Armed, mods: Modifiers) -> Option<DragStart> {
    let node = match a.what {
        What::Text => a.target,
        What::Node(n) => n,
    };
    let el = wrap(rt, node);
    let text = Value::Bool(a.what == What::Text);
    let args = [el, text, num(a.x), num(a.y), bits(mods)];
    let v = call_hook(rt, "dragStart", &args);
    let v = rush_js::embed::array_values(rt, v);
    if v.len() < 5 {
        return None;
    }
    let items = rush_js::embed::array_values(rt, v[0])
        .into_iter()
        .filter_map(|i| {
            let i = rush_js::embed::array_values(rt, i);
            Some((dom::str_arg(rt, &i, 0).ok()?, dom::str_arg(rt, &i, 1).ok()?))
        })
        .collect();
    let int = |v: Value| match v {
        Value::Number(n) => n as i32,
        _ => 0,
    };
    Some(DragStart {
        items,
        allowed: int(v[1]) as u8,
        image: match (node_of(rt, v[2]), a.what) {
            (Some(n), _) => DragPicture::Given(n, int(v[3]), int(v[4])),
            (None, What::Node(n)) => DragPicture::Source(n),
            (None, What::Text) => DragPicture::Text,
        },
    })
}

impl WebRuntime {
    /// O próximo `mouse_down` cai no texto que a pessoa selecionou na página.
    pub fn press_on_selection(&mut self, on: bool) {
        self.st_mut().drag.on_selection = on;
    }

    /// O botão está apertado em algo que se arrasta: mover o ponteiro não
    /// seleciona texto. `Some(true)`: é a própria seleção, que fica.
    pub fn drag_armed(&self) -> Option<bool> {
        let a = self.st().drag.armed.as_ref()?;
        Some(a.what == What::Text)
    }

    /// Depois de um movimento: a pessoa começou a arrastar? Roda o
    /// `dragstart`; `None`, ainda não, ou a página cancelou.
    pub fn drag_begin(
        &mut self,
        page: &mut Page,
        x: f32,
        y: f32,
        mods: Modifiers,
    ) -> Option<DragStart> {
        let s = self.st_mut();
        let a = s.drag.armed.as_ref()?;
        if s.pointer.buttons & 1 == 0 {
            s.drag.armed = None;
            return None;
        }
        if (x - a.x).hypot(y - a.y) <= a.far {
            return None;
        }
        let a = s.drag.armed.take()?;
        self.inside(page, |rt| {
            let alive = |n: NodeId| with(|s| s.doc.is_connected(n));
            let live = alive(a.target)
                && match a.what {
                    What::Node(n) => alive(n),
                    What::Text => true,
                };
            let out = if live { start(rt, &a, mods) } else { None };
            if out.is_some() {
                hand_over(rt, (x, y), mods);
            }
            checkpoint(rt);
            scripts::pump(rt);
            out
        })
    }

    /// As caixas do texto que está sendo levado, em px CSS da janela.
    pub fn drag_text_boxes(&mut self, page: &mut Page) -> Vec<rush_gfx::Rect> {
        self.inside(page, |rt| {
            let field = with(|s| {
                let f = s.focused.filter(|f| is_field(s, *f))?;
                Some(fields::selection_boxes(s, f))
            });
            field.unwrap_or_else(|| edit::selection_boxes(rt))
        })
    }

    /// O ponteiro está em `(x, y)` com estas coisas.
    pub fn drag_over(
        &mut self,
        page: &mut Page,
        (x, y): (f32, f32),
        mods: Modifiers,
        kinds: &[DragItem],
        allowed: u8,
    ) -> DragReply {
        let hit = self.hit_test(page, x, y);
        self.inside(page, |rt| {
            let Some(target) = hit.or_else(|| with(|s| s.doc.document_element())) else {
                return DragReply::Unwanted;
            };
            let el = wrap(rt, target);
            let kinds: Vec<Value> = kinds
                .iter()
                .map(|(file, mime)| {
                    let m = rt.new_string(mime);
                    rt.new_array(&[Value::Bool(*file), m])
                })
                .collect();
            let kinds = rt.new_array(&kinds);
            let allowed = Value::Number(f64::from(allowed));
            let args = [el, num(x), num(y), bits(mods), kinds, allowed];
            let v = call_hook(rt, "dragOver", &args);
            checkpoint(rt);
            scripts::pump(rt);
            match v {
                Value::Number(n) if n < 0.0 => DragReply::Refused,
                Value::Number(n) if [1.0, 2.0, 4.0].contains(&n) => DragReply::Take(n as u8),
                _ => DragReply::Unwanted,
            }
        })
    }

    pub fn drag_leave(&mut self, page: &mut Page) {
        self.inside(page, |rt| {
            call_hook(rt, "dragLeave", &[]);
            checkpoint(rt);
            scripts::pump(rt);
        });
    }

    /// Soltou aqui, com o efeito combinado. `true`: alguém ficou com os
    /// dados.
    pub fn drag_drop(
        &mut self,
        page: &mut Page,
        (x, y): (f32, f32),
        mods: Modifiers,
        (effect, allowed): (u8, u8),
        content: DragContent,
    ) -> bool {
        let hit = self.hit_test(page, x, y);
        self.inside(page, |rt| {
            let Some(target) = hit.or_else(|| with(|s| s.doc.document_element())) else {
                return false;
            };
            let el = wrap(rt, target);
            let texts: Vec<Value> = content
                .items
                .iter()
                .map(|(k, v)| {
                    let pair = [rt.new_string(k), rt.new_string(v)];
                    rt.new_array(&pair)
                })
                .collect();
            let texts = rt.new_array(&texts);
            let files = dom::files_value(rt, &content.files);
            let n = |v: u8| Value::Number(f64::from(v));
            let args = [
                el,
                num(x),
                num(y),
                bits(mods),
                n(effect),
                n(allowed),
                texts,
                files,
            ];
            let took = matches!(call_hook(rt, "dragDrop", &args), Value::Bool(true));
            checkpoint(rt);
            scripts::pump(rt);
            with(dom::sync_caret);
            took
        })
    }

    /// Para a origem: o evento `drag`.
    pub fn drag_moved(&mut self, page: &mut Page, x: f32, y: f32, mods: Modifiers) {
        self.inside(page, |rt| {
            let kind = rt.new_string("drag");
            call_hook(rt, "dragTell", &[kind, num(x), num(y), bits(mods)]);
            checkpoint(rt);
            scripts::pump(rt);
        });
    }

    /// Para a origem: acabou, com este efeito (`dragend`).
    pub fn drag_end(&mut self, page: &mut Page, x: f32, y: f32, mods: Modifiers, effect: u8) {
        self.inside(page, |rt| {
            let effect = Value::Number(f64::from(effect));
            call_hook(rt, "dragEnd", &[num(x), num(y), bits(mods), effect]);
            checkpoint(rt);
            scripts::pump(rt);
            with(dom::sync_caret);
        });
    }
}

/// `dropInField(campo, x, y, texto, mover)`: o texto entra no ponto e fica
/// selecionado. `mover`: sai de onde estava no mesmo campo.
pub(crate) fn drop_in_field(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = this_node(rt, arg(args, 0))?;
    let at = (
        dom::num_arg(rt, args, 1)? as f32,
        dom::num_arg(rt, args, 2)? as f32,
    );
    let text = dom::str_arg(rt, args, 3)?;
    let within = matches!(arg(args, 4), Value::Bool(true));
    let Some(mut pos) = with(|s| fields::spot_at(s, id, at)) else {
        return Ok(Value::Bool(false));
    };
    if within {
        let (lo, hi) = with(|s| fields::selection(s, id));
        if (lo..=hi).contains(&pos) {
            return Ok(Value::Bool(false));
        }
        if !fields::change(rt, id, "deleteByDrag", None, false, |_| {
            Some((lo, hi, String::new()))
        }) {
            return Ok(Value::Bool(false));
        }
        if pos > hi {
            pos -= hi - lo;
        }
    }
    dom::set_focus_node(rt, Some(id), false);
    with(|s| fields::set_caret(s, id, pos, pos));
    let done = crate::insert_text_into(rt, id, &text, "insertFromDrop", false);
    if done {
        with(|s| {
            let (_, end) = fields::selection(s, id);
            fields::set_caret(s, id, pos.min(end), end);
        });
    }
    Ok(Value::Bool(done))
}

/// `eraseDragged(campo)`: o texto selecionado foi levado para outro lugar.
pub(crate) fn erase_dragged(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = this_node(rt, arg(args, 0))?;
    let (lo, hi) = with(|s| fields::selection(s, id));
    let done = lo < hi
        && fields::change(rt, id, "deleteByDrag", None, false, |_| {
            Some((lo, hi, String::new()))
        });
    Ok(Value::Bool(done))
}
