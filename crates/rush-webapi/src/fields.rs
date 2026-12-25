//! Edição dos campos de formulário: o cursor e a seleção num texto de uma ou
//! mais linhas, as partes de uma data e o pedido do seletor (calendário,
//! horas, cor) à janela. A posição de cada caractere vem do layout
//! (`rush_layout::field_geom`), com as mesmas linhas que a pessoa vê.

use std::rc::Rc;

use rush_dom::NodeId;
use rush_engine::Page;
use rush_forms::{color, number, Clock, Draft, Kind};
use rush_gfx::Rect;
use rush_js::{Runtime, Value};
use rush_layout::{FieldDate, FieldGeom, FieldText};
use rush_style::fields as shown;

use crate::dom::{self, editable_text, input_type};
use crate::state::{with, State, Target};
use crate::{checkpoint, scripts, wrap, Modifiers, WebRuntime};

/// Pedido para abrir o seletor de um campo.
#[derive(Clone, Debug, PartialEq)]
pub struct PickerAsk {
    pub node: u32,
    /// O `type` do campo: `date`, `time`... ou `color`.
    pub kind: String,
    pub value: String,
    pub min: String,
    pub max: String,
    pub step: String,
    /// As linhas do menu de um `<select>`.
    pub options: Vec<rush_ipc::PickerOption>,
    /// Caixa do campo em px CSS da janela da página.
    pub rect: Rect,
}

impl WebRuntime {
    /// O seletor que a página pediu desde a última chamada.
    pub fn take_picker(&mut self) -> Option<PickerAsk> {
        self.st_mut().picker_ask.take()
    }

    /// O que a pessoa escolheu no seletor. `done`: é a escolha final (na
    /// cor, arrastar manda valores no caminho).
    pub fn picker_value(&mut self, page: &mut Page, node: u32, value: &str, done: bool) {
        let id = NodeId(node);
        self.inside(page, |rt| {
            pick(rt, id, value, done);
            checkpoint(rt);
            scripts::pump(rt);
            with(dom::sync_caret);
        });
    }
}

// --------------------------------------------------------------- geometria

pub(crate) fn caret_of(s: &State, id: NodeId, len: usize) -> (usize, usize) {
    let (a, c) = s.carets.get(&id).copied().unwrap_or((len, len));
    (a.min(len), c.min(len))
}

/// O que há dentro da caixa do campo, em px da página (ou da janela, num
/// elemento fixo; o segundo valor diz).
fn geom(s: &mut State, id: NodeId) -> Option<(FieldGeom, bool)> {
    let b = crate::geom::rect_in_sync(s, id)?;
    if s.styles().and_then(|st| st.get(id)).is_none() {
        crate::computed::ensure_styles(s);
    }
    let scroll = if s.doc.is_tag(id, "textarea") {
        s.box_scrolls.get(&id).map(|b| b.pos)
    } else {
        s.field_scroll.get(&id).copied()
    };
    let border = Rect::new(b.x, b.y, b.w, b.h);
    let m = crate::geom::measurer(s);
    let g = rush_layout::field_geom(
        &s.doc,
        s.styles()?,
        &*m,
        id,
        border,
        scroll.unwrap_or_default(),
    )?;
    Some((g, b.fixed))
}

fn text_geom(s: &mut State, id: NodeId) -> Option<(FieldText, bool)> {
    match geom(s, id)? {
        (FieldGeom::Text(t), fixed) => Some((t, fixed)),
        _ => None,
    }
}

fn date_geom(s: &mut State, id: NodeId) -> Option<(FieldDate, bool)> {
    match geom(s, id)? {
        (FieldGeom::Date(d), fixed) => Some((d, fixed)),
        _ => None,
    }
}

/// O ponto da janela nas coordenadas da caixa.
fn local(s: &State, (x, y): (f32, f32), fixed: bool) -> (f32, f32) {
    if fixed {
        (x, y)
    } else {
        (x + s.scroll.0, y + s.scroll.1)
    }
}

// ----------------------------------------------------------- cursor e texto

/// Move o cursor (com `anchor` diferente, seleciona) e o deixa à vista.
pub(crate) fn set_caret(s: &mut State, id: NodeId, anchor: usize, pos: usize) {
    if s.carets.insert(id, (anchor, pos)) != Some((anchor, pos)) {
        s.doc.touch_node(id);
    }
    reveal(s, id);
}

/// Rola o campo até o cursor aparecer.
pub(crate) fn reveal(s: &mut State, id: NodeId) {
    // Só com caixas já conhecidas: não vale um layout síncrono por tecla.
    if s.boxes.as_ref().map_or(true, |(_, b)| !b.contains_key(&id)) {
        return;
    }
    let Some((t, _)) = text_geom(s, id) else {
        return;
    };
    let len = editable_text(s, id).chars().count();
    let (_, pos) = caret_of(s, id, len);
    let m = crate::geom::measurer(s);
    let to = t.reveal(&*m, pos);
    scroll_field(s, id, to);
}

fn scroll_field(s: &mut State, id: NodeId, to: [f32; 2]) {
    let now = if s.doc.is_tag(id, "textarea") {
        let b = s.box_scrolls.get_mut(&id);
        b.map_or([0.0; 2], |b| std::mem::replace(&mut b.pos, to))
    } else {
        s.field_scroll.insert(id, to).unwrap_or_default()
    };
    if now != to {
        s.box_scroll_requests.insert(id, to);
    }
}

/// O foco saiu: um campo de uma linha volta a mostrar o começo do texto.
pub(crate) fn blurred(s: &mut State, id: NodeId) {
    if s.field_scroll.remove(&id).is_some_and(|p| p != [0.0; 2]) {
        s.box_scroll_requests.insert(id, [0.0; 2]);
    }
    if let Some(d) = s.drafts.get(&id) {
        // Só fica o que ainda não é uma data.
        if !d.any() || !d.value().is_empty() {
            Rc::make_mut(&mut s.drafts).remove(&id);
        }
    }
    s.goal_x = None;
}

#[derive(PartialEq)]
enum CharKind {
    Space,
    Word,
    Other,
}

fn kind_of(c: char) -> CharKind {
    if c.is_whitespace() {
        CharKind::Space
    } else if c.is_alphanumeric() || c == '_' {
        CharKind::Word
    } else {
        CharKind::Other
    }
}

pub(crate) fn word_left(t: &[char], mut i: usize) -> usize {
    while i > 0 && kind_of(t[i - 1]) == CharKind::Space {
        i -= 1;
    }
    if i > 0 {
        let k = kind_of(t[i - 1]);
        while i > 0 && kind_of(t[i - 1]) == k {
            i -= 1;
        }
    }
    i
}

/// Começo da próxima palavra, como no Windows.
pub(crate) fn word_right(t: &[char], mut i: usize) -> usize {
    if i < t.len() {
        let k = kind_of(t[i]);
        while i < t.len() && kind_of(t[i]) == k {
            i += 1;
        }
    }
    while i < t.len() && kind_of(t[i]) == CharKind::Space {
        i += 1;
    }
    i
}

/// A palavra em volta de `i` (duplo clique).
pub(crate) fn word_at(t: &[char], i: usize) -> (usize, usize) {
    if t.is_empty() {
        return (0, 0);
    }
    let i = i.min(t.len() - 1);
    let k = kind_of(t[i]);
    let a = (0..i).rev().take_while(|j| kind_of(t[*j]) == k).count();
    let b = (i..t.len()).take_while(|j| kind_of(t[*j]) == k).count();
    (i - a, i + b)
}

/// Vizinho de `i` sem partir um emoji ou uma letra com acento composto.
fn step_char(t: &[char], i: usize, forward: bool) -> usize {
    let starts = rush_unicode::grapheme::starts(t);
    if forward {
        (i + 1..t.len()).find(|j| starts[*j]).unwrap_or(t.len())
    } else {
        (0..i).rev().find(|j| starts[*j]).unwrap_or(0)
    }
}

/// Teclas que movem o cursor. `false`: não é uma delas.
pub(crate) fn move_key(id: NodeId, key: &str, mods: Modifiers) -> bool {
    with(|s| {
        let t: Vec<char> = editable_text(s, id).chars().collect();
        let (a, c) = caret_of(s, id, t.len());
        let ctrl = mods.ctrl || mods.meta;
        let multi = !s.doc.is_tag(id, "input");
        let goal = s.goal_x.take();
        let to = match key {
            "ArrowLeft" if a != c && !mods.shift && !ctrl => a.min(c),
            "ArrowRight" if a != c && !mods.shift && !ctrl => a.max(c),
            "ArrowLeft" if ctrl => word_left(&t, c),
            "ArrowRight" if ctrl => word_right(&t, c),
            "ArrowLeft" => step_char(&t, c, false),
            "ArrowRight" => step_char(&t, c, true),
            "Home" if ctrl || !multi => 0,
            "End" if ctrl || !multi => t.len(),
            "Home" | "End" | "ArrowUp" | "ArrowDown" | "PageUp" | "PageDown" if multi => {
                let Some((f, _)) = text_geom(s, id) else {
                    // Sem linhas conhecidas (`contenteditable`).
                    let to = match key {
                        "Home" => 0,
                        "End" => t.len(),
                        _ => return false,
                    };
                    set_caret(s, id, if mods.shift { a } else { to }, to);
                    return true;
                };
                let row = f.row_of(c);
                let m = crate::geom::measurer(s);
                let x = goal.unwrap_or_else(|| f.caret_at(&*m, c).0 + f.scroll[0]);
                let page = ((f.view.h / f.line_h.max(1.0)).floor() as usize).max(2) - 1;
                let last = f.rows.len() - 1;
                let next = match key {
                    "Home" => None,
                    "End" => None,
                    "ArrowUp" => Some(row.checked_sub(1)),
                    "ArrowDown" => Some((row < last).then_some(row + 1)),
                    "PageUp" => Some((row > 0).then(|| row.saturating_sub(page))),
                    _ => Some((row < last).then(|| (row + page).min(last))),
                };
                match next {
                    None if key == "Home" => f.rows[row].start,
                    None => f.row_end(row),
                    Some(r) => {
                        // A coluna de partida vale até outra tecla.
                        s.goal_x = Some(x);
                        match r {
                            Some(r) => f.pos_in_row(&*m, r, x - f.scroll[0]),
                            None if matches!(key, "ArrowUp" | "PageUp") => 0,
                            None => t.len(),
                        }
                    }
                }
            }
            _ => return false,
        };
        set_caret(s, id, if mods.shift { a } else { to }, to);
        true
    })
}

/// O que `Backspace`/`Delete` apaga; `None` se não há nada.
pub(crate) fn erase_range(s: &State, id: NodeId, key: &str, ctrl: bool) -> Option<(usize, usize)> {
    let t: Vec<char> = editable_text(s, id).chars().collect();
    let (a, c) = caret_of(s, id, t.len());
    let (lo, hi) = match (a == c, key == "Backspace") {
        (false, _) => (a.min(c), a.max(c)),
        (true, true) if ctrl => (word_left(&t, c), c),
        // Só o último sinal de um acento composto sai, como no Chrome; um
        // emoji sai inteiro.
        (true, true) => (step_char(&t, c, false), c),
        (true, false) if ctrl => (c, word_right(&t, c)),
        (true, false) => (c, step_char(&t, c, true)),
    };
    (lo < hi).then_some((lo, hi))
}

/// Uma troca no texto do campo, em letras.
struct Change {
    kind: &'static str,
    at: usize,
    cut: String,
    put: String,
    before: (usize, usize),
}

/// Histórico de um campo.
#[derive(Default)]
pub(crate) struct Log {
    undo: Vec<Change>,
    redo: Vec<Change>,
    /// O valor depois da última mudança: se um script o trocou, o que havia
    /// para desfazer não vale mais.
    value: u64,
    /// A próxima letra continua a última mudança.
    open: bool,
}

const MAX_UNDO: usize = 200;

fn mark(t: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    t.hash(&mut h);
    h.finish()
}

fn splice(val: &str, at: usize, cut: usize, put: &str) -> (String, String) {
    let mut out = String::with_capacity(val.len() + put.len());
    let mut it = val.chars();
    out.extend(it.by_ref().take(at));
    let gone = it.by_ref().take(cut).collect();
    out.push_str(put);
    out.extend(it);
    (out, gone)
}

impl Log {
    fn note(&mut self, old: &str, c: Change, new: &str) {
        if self.value != mark(old) {
            self.undo.clear();
            self.open = false;
        }
        self.redo.clear();
        self.value = mark(new);
        let open = std::mem::replace(&mut self.open, true);
        if let Some(l) = self.undo.last_mut().filter(|l| open && l.kind == c.kind) {
            // Letras seguidas voltam juntas, uma palavra por vez.
            let end = l.at + l.put.chars().count();
            let new_word =
                l.put.ends_with(char::is_whitespace) && !c.put.starts_with(char::is_whitespace);
            if c.kind == "insertText" && c.cut.is_empty() && c.at == end && !new_word {
                l.put.push_str(&c.put);
                return;
            }
            let erased = c.put.is_empty() && l.put.is_empty();
            if erased && c.at + c.cut.chars().count() == l.at {
                l.at = c.at;
                l.cut.insert_str(0, &c.cut);
                return;
            }
            if erased && c.at == l.at {
                l.cut.push_str(&c.cut);
                return;
            }
        }
        self.undo.push(c);
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
    }
}

/// `beforeinput` ou `input` num campo. `false`: a página cancelou.
pub(crate) fn tell(rt: &mut Runtime, id: NodeId, ty: &str, kind: &str, data: Option<&str>) -> bool {
    let args = [
        wrap::wrap(rt, id),
        rt.new_string(ty),
        rt.new_string(kind),
        match data {
            Some(d) => rt.new_string(d),
            None => Value::Null,
        },
    ];
    !matches!(dom::call_hook(rt, "fieldInput", &args), Value::Bool(false))
}

/// A pessoa muda o texto do campo: `beforeinput`, a troca que `what` diz
/// (olhada depois do evento) e `input`. `quiet`: sem o primeiro, como em
/// `execCommand`.
pub(crate) fn change(
    rt: &mut Runtime,
    id: NodeId,
    kind: &'static str,
    data: Option<&str>,
    quiet: bool,
    what: impl FnOnce(&State) -> Option<(usize, usize, String)>,
) -> bool {
    if with(|s| locked(s, id)) || (!quiet && !tell(rt, id, "beforeinput", kind, data)) {
        return false;
    }
    let next = with(|s| {
        if !s.doc.is_connected(id) {
            return None;
        }
        let (lo, hi, put) = what(s)?;
        let val = editable_text(s, id);
        let before = caret_of(s, id, val.chars().count());
        let (out, cut) = splice(&val, lo, hi - lo, &put);
        let end = lo + put.chars().count();
        let c = Change {
            kind,
            at: lo,
            cut,
            put,
            before,
        };
        s.field_logs.entry(id).or_default().note(&val, c, &out);
        s.carets.insert(id, (end, end));
        s.dirty_value = Some(id);
        crate::typed::note(s, id);
        Some(out)
    });
    let Some(v) = next else {
        return false;
    };
    dom::set_editable_text(rt, id, &v);
    with(|s| reveal(s, id));
    tell(rt, id, "input", kind, data);
    true
}

/// Desfaz (ou refaz) a última mudança do campo.
pub(crate) fn time_travel(rt: &mut Runtime, id: NodeId, back: bool, quiet: bool) -> bool {
    let kind = if back { "historyUndo" } else { "historyRedo" };
    let any = with(|s| {
        let now = mark(&editable_text(s, id));
        let l = s.field_logs.get(&id);
        l.is_some_and(|l| l.value == now && !if back { &l.undo } else { &l.redo }.is_empty())
    });
    if !any || with(|s| locked(s, id)) {
        return false;
    }
    if !quiet && !tell(rt, id, "beforeinput", kind, None) {
        return false;
    }
    let next = with(|s| {
        let val = editable_text(s, id);
        let l = s
            .field_logs
            .get_mut(&id)
            .filter(|l| l.value == mark(&val))?;
        let c = if back { &mut l.undo } else { &mut l.redo }.pop()?;
        let (gone, put) = if back {
            (&c.put, &c.cut)
        } else {
            (&c.cut, &c.put)
        };
        let (out, _) = splice(&val, c.at, gone.chars().count(), put);
        let end = c.at + put.chars().count();
        let to = if back { c.before } else { (end, end) };
        l.value = mark(&out);
        l.open = false;
        if back { &mut l.redo } else { &mut l.undo }.push(c);
        s.carets.insert(id, to);
        s.dirty_value = Some(id);
        Some(out)
    });
    let Some(v) = next else {
        return false;
    };
    dom::set_editable_text(rt, id, &v);
    with(|s| reveal(s, id));
    tell(rt, id, "input", kind, None);
    true
}

/// `Backspace`, `Delete` ou recortar.
pub(crate) fn erase(rt: &mut Runtime, id: NodeId, key: &'static str, ctrl: bool, quiet: bool) {
    let some = with(|s| {
        let len = editable_text(s, id).chars().count();
        let (a, c) = caret_of(s, id, len);
        a != c
    });
    let kind = match (key, ctrl && !some) {
        ("Backspace", false) => "deleteContentBackward",
        ("Backspace", true) => "deleteWordBackward",
        ("Delete", false) => "deleteContentForward",
        ("Delete", true) => "deleteWordForward",
        _ => "deleteByCut",
    };
    change(rt, id, kind, None, quiet, |s| {
        let (lo, hi) = erase_range(s, id, key, ctrl)?;
        Some((lo, hi, String::new()))
    });
}

/// O texto selecionado no campo em foco, se dá para copiar.
fn selected(s: &State) -> Option<String> {
    let id = s.focused.filter(|f| s.doc.is_connected(*f))?;
    if s.doc.element(id).and_then(shown::date_kind).is_some() {
        return Some(value_of(s, id));
    }
    if input_type(s, id) == "password" {
        return None;
    }
    let val = editable_text(s, id);
    let (a, c) = caret_of(s, id, val.chars().count());
    let len = a.abs_diff(c);
    Some(val.chars().skip(a.min(c)).take(len).collect())
}

pub(crate) fn js_selected(rt: &mut Runtime, _: Value, _: &[Value]) -> dom::R {
    let t = with(|s| selected(s)).unwrap_or_default();
    Ok(rt.new_string(&t))
}

/// `execCommand` com o foco num campo.
pub(crate) fn js_command(rt: &mut Runtime, _: Value, args: &[Value]) -> dom::R {
    let cmd = dom::str_arg(rt, args, 0)?;
    let text = dom::str_arg(rt, args, 1)?;
    let Some(id) = with(|s| {
        let f = s.focused.filter(|f| s.doc.is_connected(*f))?;
        dom::is_editable_or_select(&s.doc, f).then_some(f)
    }) else {
        return Ok(Value::Bool(false));
    };
    let area = with(|s| s.doc.is_tag(id, "textarea"));
    let done = match cmd.as_str() {
        "inserttext" => crate::insert_text_into(rt, id, &text, "insertText", true),
        "insertparagraph" | "insertlinebreak" if area => {
            crate::insert_text_into(rt, id, "\n", "insertLineBreak", true)
        }
        "delete" => {
            erase(rt, id, "Backspace", false, true);
            true
        }
        "forwarddelete" => {
            erase(rt, id, "Delete", false, true);
            true
        }
        // Veio da tecla: o evento `cut` já passou.
        "cut" if with(|s| locked(s, id) || date_kind_of(s, id).is_some()) => false,
        "cut" => {
            erase(rt, id, "Cut", false, false);
            true
        }
        "undo" => time_travel(rt, id, true, true),
        "redo" => time_travel(rt, id, false, true),
        "selectall" => {
            with(|s| {
                let len = editable_text(s, id).chars().count();
                set_caret(s, id, 0, len);
            });
            true
        }
        _ => false,
    };
    Ok(Value::Bool(done))
}

fn date_kind_of(s: &State, id: NodeId) -> Option<Kind> {
    s.doc.element(id).and_then(shown::date_kind)
}

/// O texto que entra no campo: um número só aceita os sinais dele, e a
/// vírgula decimal vira o ponto do valor.
pub(crate) fn filter_typed(s: &State, id: NodeId, text: &str) -> String {
    if !s.doc.is_tag(id, "input") {
        return text.to_string();
    }
    if input_type(s, id) == "number" {
        return text
            .chars()
            .filter(|c| number::can_type(*c))
            .map(|c| if c == ',' { '.' } else { c })
            .collect();
    }
    text.replace(['\n', '\r'], "")
}

// ------------------------------------------------------------------- mouse

/// Botão esquerdo num campo em que se digita: põe o cursor, começa a
/// seleção, escolhe a parte da data ou aciona as setas do número.
pub(crate) fn press(rt: &mut Runtime, id: NodeId, at: (f32, f32), mods: Modifiers, double: bool) {
    if date_kind(id).is_some() {
        with(|s| {
            let Some((d, fixed)) = date_geom(s, id) else {
                return;
            };
            let (x, y) = local(s, at, fixed);
            if d.button.is_some_and(|b| b.contains(x, y)) {
                return;
            }
            let far = |r: &Rect| (r.x - x).max(x - r.right()).max(0.0);
            let near = (0..d.parts.len()).min_by(|a, b| {
                let (a, b) = (far(&d.parts[*a]), far(&d.parts[*b]));
                a.total_cmp(&b)
            });
            if let Some(i) = near {
                focus_part(s, id, i);
            }
        });
        return;
    }
    let spin = with(|s| {
        let (t, fixed) = text_geom(s, id)?;
        let (x, y) = local(s, at, fixed);
        if let Some(r) = t.spin.filter(|r| r.contains(x, y)) {
            return Some(if y < r.y + r.h / 2.0 { 1 } else { -1 });
        }
        let m = crate::geom::measurer(s);
        let pos = t.pos_at(&*m, x, y);
        let text: Vec<char> = editable_text(s, id).chars().collect();
        s.goal_x = None;
        if double {
            let (a, b) = if input_type(s, id) == "password" {
                (0, text.len())
            } else {
                word_at(&text, pos)
            };
            set_caret(s, id, a, b);
        } else {
            let anchor = if mods.shift {
                caret_of(s, id, text.len()).0
            } else {
                pos
            };
            set_caret(s, id, anchor, pos);
            s.drag_field = Some(id);
        }
        None
    });
    if let Some(dir) = spin {
        step_number(rt, id, dir);
    }
}

/// O lugar do texto em `at` (px CSS da janela).
pub(crate) fn spot_at(s: &mut State, id: NodeId, at: (f32, f32)) -> Option<usize> {
    let (t, fixed) = text_geom(s, id)?;
    let (x, y) = local(s, at, fixed);
    let m = crate::geom::measurer(s);
    Some(t.pos_at(&*m, x, y))
}

/// Começo e fim do que está selecionado no campo.
pub(crate) fn selection(s: &State, id: NodeId) -> (usize, usize) {
    let (a, c) = caret_of(s, id, editable_text(s, id).chars().count());
    (a.min(c), a.max(c))
}

/// As caixas do texto selecionado, na janela.
pub(crate) fn selection_boxes(s: &mut State, id: NodeId) -> Vec<Rect> {
    let (lo, hi) = selection(s, id);
    let Some((t, fixed)) = text_geom(s, id) else {
        return Vec::new();
    };
    let (dx, dy) = if fixed { (0.0, 0.0) } else { s.scroll };
    let m = crate::geom::measurer(s);
    t.selection(&*m, lo, hi)
        .iter()
        .map(|r| r.intersect(&t.view).translate(-dx, -dy))
        .collect()
}

/// O ponto está em cima do texto selecionado?
pub(crate) fn on_selection(s: &mut State, id: NodeId, (x, y): (f32, f32)) -> bool {
    let (lo, hi) = selection(s, id);
    // Um pouco para cada lado: no vazio depois do texto, não.
    lo < hi
        && spot_at(s, id, (x + 5.0, y)).is_some_and(|p| p > lo)
        && spot_at(s, id, (x - 5.0, y)).is_some_and(|p| p < hi)
}

/// Botão direito: o cursor vai para o ponto, a não ser que ele esteja
/// dentro da seleção.
pub(crate) fn context_press(s: &mut State, id: NodeId, at: (f32, f32)) {
    let Some((t, fixed)) = text_geom(s, id) else {
        return;
    };
    let (x, y) = local(s, at, fixed);
    let m = crate::geom::measurer(s);
    let pos = t.pos_at(&*m, x, y);
    let (a, c) = caret_of(s, id, editable_text(s, id).chars().count());
    if a == c || !(a.min(c)..=a.max(c)).contains(&pos) {
        set_caret(s, id, pos, pos);
    }
}

/// O que o menu de contexto oferece no campo (`None`: não se digita nele).
pub(crate) fn menu_state(s: &State, id: NodeId) -> Option<rush_ipc::MenuEdit> {
    let e = s.doc.element(id)?;
    let text = match &*e.tag {
        "textarea" => true,
        "input" => dom::is_text_input_type(&input_type(s, id)) && shown::date_kind(e).is_none(),
        _ => false,
    };
    if !text || shown::disabled(&s.doc, id) {
        return None;
    }
    let val = editable_text(s, id);
    let write = !locked(s, id);
    let now = mark(&val);
    let log = s.field_logs.get(&id).filter(|l| write && l.value == now);
    Some(rush_ipc::MenuEdit {
        undo: log.is_some_and(|l| !l.undo.is_empty()),
        redo: log.is_some_and(|l| !l.redo.is_empty()),
        copy: selected(s).is_some_and(|t| !t.is_empty()),
        write,
        select_all: !val.is_empty(),
        rich: false,
    })
}

/// Ponteiro andando com o botão apertado: a seleção vai até ele.
pub(crate) fn drag(s: &mut State, at: (f32, f32)) {
    let Some(id) = s.drag_field.filter(|id| s.focused == Some(*id)) else {
        return;
    };
    let Some((t, fixed)) = text_geom(s, id) else {
        return;
    };
    let (x, y) = local(s, at, fixed);
    let m = crate::geom::measurer(s);
    let pos = t.pos_at(&*m, x, y);
    let len = editable_text(s, id).chars().count();
    let (a, _) = caret_of(s, id, len);
    set_caret(s, id, a, pos);
}

/// Clique completo: no ícone de uma data, abre o calendário.
pub(crate) fn clicked(target: NodeId, at: (f32, f32)) {
    if date_kind(target).is_none() {
        return;
    }
    with(|s| {
        let Some((d, fixed)) = date_geom(s, target) else {
            return;
        };
        let (x, y) = local(s, at, fixed);
        if d.button.is_some_and(|b| b.contains(x, y)) {
            ask_picker(s, target);
        }
    });
}

/// Setas de um número (as do teclado também): `stepUp` com os eventos.
pub(crate) fn step_number(rt: &mut Runtime, id: NodeId, dir: i32) {
    if with(|s| locked(s, id)) {
        return;
    }
    let t = wrap::wrap(rt, id);
    dom::call_hook(rt, "stepField", &[t, Value::Number(f64::from(dir))]);
    with(|s| {
        let len = editable_text(s, id).chars().count();
        s.goal_x = None;
        set_caret(s, id, len, len);
    });
}

/// Desabilitado ou só para leitura (que não existe numa cor).
fn locked(s: &State, id: NodeId) -> bool {
    s.doc.element(id).map_or(true, |e| {
        let read_only = e.attr("readonly").is_some() && input_type(s, id) != "color";
        read_only || shown::disabled(&s.doc, id)
    })
}

// ------------------------------------------------------------------- datas

pub(crate) fn date_kind(id: NodeId) -> Option<Kind> {
    with(|s| s.doc.element(id).and_then(shown::date_kind))
}

/// O rascunho em edição (com o que já foi digitado) ou o do valor.
fn draft(s: &State, id: NodeId, kind: Kind) -> Option<Draft> {
    let known = s.drafts.get(&id).filter(|d| d.kind == kind).cloned();
    known.or_else(|| {
        let e = s.doc.element(id)?;
        Some(Draft::new(
            kind,
            e.value().unwrap_or(""),
            &shown::limits(e, kind),
        ))
    })
}

fn focus_part(s: &mut State, id: NodeId, part: usize) {
    if s.date_part != part {
        s.date_part = part;
        if let Some(d) = Rc::make_mut(&mut s.drafts).get_mut(&id) {
            d.leave();
        }
    }
    s.doc.touch_node(id);
}

/// O campo ganhou o foco: a primeira parte (a última, voltando com
/// `Shift+Tab`).
pub(crate) fn focused(s: &mut State, id: NodeId, backwards: bool) {
    let Some(kind) = s.doc.element(id).and_then(shown::date_kind) else {
        return;
    };
    let last = draft(s, id, kind).map_or(0, |d| d.parts().len().saturating_sub(1));
    s.date_part = if backwards { last } else { 0 };
}

/// Data e hora de agora no fuso da pessoa.
fn clock(rt: &mut Runtime) -> Clock {
    Clock {
        ms: rush_js::embed::local_now(rt) as i64,
    }
}

/// Tecla num campo de data. `false`: segue o caminho comum (`Tab` na última
/// parte, atalhos).
pub(crate) fn date_key(
    rt: &mut Runtime,
    id: NodeId,
    kind: Kind,
    key: &str,
    text: &str,
    mods: Modifiers,
) -> bool {
    let now = clock(rt);
    let Some((mut d, part)) = with(|s| {
        let d = draft(s, id, kind)?;
        let part = s.date_part.min(d.parts().len() - 1);
        Some((d, part))
    }) else {
        return false;
    };
    let last = d.parts().len() - 1;
    let go = |to: usize| with(|s| focus_part(s, id, to));
    let open = matches!(key, "F4" | " ") || (mods.alt && matches!(key, "ArrowDown" | "ArrowUp"));
    if open {
        with(|s| ask_picker(s, id));
        return true;
    }
    if mods.ctrl || mods.meta || mods.alt {
        return false;
    }
    match key {
        "Tab" => {
            let to = if mods.shift {
                part.checked_sub(1)
            } else {
                (part < last).then_some(part + 1)
            };
            if let Some(to) = to {
                go(to);
            }
            return to.is_some();
        }
        "ArrowLeft" => {
            go(part.saturating_sub(1));
            return true;
        }
        "ArrowRight" => {
            go((part + 1).min(last));
            return true;
        }
        "Home" => {
            go(0);
            return true;
        }
        "End" => {
            go(last);
            return true;
        }
        _ => {}
    }
    if with(|s| locked(s, id)) {
        return matches!(key, "ArrowUp" | "ArrowDown");
    }
    let mut next = false;
    match key {
        "ArrowUp" => d.step(part, 1, now),
        "ArrowDown" => d.step(part, -1, now),
        "Backspace" | "Delete" => d.clear(part),
        _ => {
            let typed = if text.is_empty() { key } else { text };
            let mut it = typed.chars();
            let (Some(c), None) = (it.next(), it.next()) else {
                return false;
            };
            let t = d.type_char(part, c);
            if !t.used {
                return !c.is_control();
            }
            next = t.next;
        }
    }
    commit(rt, id, d);
    // O tratador pode ter tirado o foco daqui.
    if next && part < last && with(|s| s.focused == Some(id)) {
        go(part + 1);
    }
    true
}

/// Texto colado ou de um teclado na tela: uma data inteira ou o que se
/// digitaria.
pub(crate) fn date_text(rt: &mut Runtime, id: NodeId, kind: Kind, text: &str) {
    let text = text.trim();
    if with(|s| locked(s, id)) {
        return;
    }
    if kind.parse(text).is_some() {
        pick(rt, id, text, true);
        return;
    }
    for c in text.chars().take(32) {
        let mut b = [0u8; 4];
        date_key(
            rt,
            id,
            kind,
            "",
            c.encode_utf8(&mut b),
            Modifiers::default(),
        );
    }
}

/// Guarda o rascunho e, se o valor mudou, avisa a página.
fn commit(rt: &mut Runtime, id: NodeId, d: Draft) {
    let value = d.value();
    let changed = with(|s| {
        let old = s.doc.element(id).and_then(|e| e.value());
        let changed = old.unwrap_or("") != value;
        Rc::make_mut(&mut s.drafts).insert(id, d);
        s.doc.touch_node(id);
        changed
    });
    if changed {
        dom::set_editable_text(rt, id, &value);
        dom::fire(rt, Target::Node(id), "input", true);
        dom::fire(rt, Target::Node(id), "change", true);
    }
}

// ------------------------------------------------------------------- valor

/// O valor de um `<input>` como o JS e o envio do formulário o veem: o
/// atributo, saneado conforme o tipo.
pub(crate) fn value_of(s: &State, id: NodeId) -> String {
    let raw = s.doc.element(id).and_then(|e| e.value()).unwrap_or("");
    sanitize(s, id, raw)
}

pub(crate) fn sanitize(s: &State, id: NodeId, raw: &str) -> String {
    let ty = input_type(s, id);
    if let Some(kind) = Kind::of(&ty) {
        return kind.sanitize(raw);
    }
    match &*ty {
        "number" => number::parse(raw).map_or_else(String::new, |_| raw.to_string()),
        "color" => color::sanitize(raw),
        "range" => {
            let num = |n: &str| s.doc.element(id)?.attr(n).and_then(number::parse);
            let min = num("min").unwrap_or(0.0);
            let max = num("max").unwrap_or(100.0).max(min);
            let v = number::parse(raw).unwrap_or(min + (max - min) / 2.0);
            let mut v = v.clamp(min, max);
            let any = s.doc.element(id).and_then(|e| e.attr("step")) == Some("any");
            if !any {
                let step = num("step").filter(|n| *n > 0.0).unwrap_or(1.0);
                v = min + ((v - min) / step).round() * step;
                if v > max {
                    v -= step;
                }
                // Tira o ruído de somar décimos.
                v = (v * 1e10).round() / 1e10;
            }
            format!("{v}")
        }
        "text" | "search" | "tel" | "password" => raw.replace(['\n', '\r'], ""),
        "url" | "email" => raw.replace(['\n', '\r'], "").trim().to_string(),
        _ => raw.to_string(),
    }
}

/// O campo tem um valor próprio, além do atributo? Os outros tipos
/// (`hidden`, `submit`, `checkbox`...) só têm o atributo.
fn owns_value(s: &State, id: NodeId) -> bool {
    let ty = input_type(s, id);
    s.doc.is_tag(id, "textarea")
        || s.doc.is_tag(id, "input")
            && (dom::is_text_input_type(&ty) || matches!(&*ty, "color" | "range"))
}

/// Troca o valor de um campo. O atributo (`getAttribute`, `[value=""]`,
/// `outerHTML`, o que `form.reset()` devolve) fica como está.
pub(crate) fn put_value(rt: &mut Runtime, id: NodeId, value: &str) {
    let own = with(|s| {
        let own = owns_value(s, id);
        s.doc.set_value(id, own.then_some(value));
        own
    });
    if !own {
        dom::set_attr(rt, id, "value", value);
    }
}

/// `defaultValue`: o do atributo.
pub(crate) fn default_of(s: &State, id: NodeId) -> String {
    let e = s.doc.element(id);
    e.and_then(|e| e.attr("value")).unwrap_or("").to_string()
}

/// O JS trocou o valor: o que estava pela metade não vale mais.
pub(crate) fn replaced(s: &mut State, id: NodeId) {
    if s.drafts.contains_key(&id) {
        Rc::make_mut(&mut s.drafts).remove(&id);
        s.doc.touch_node(id);
    }
}

/// Mostra ao layout a parte em foco e os rascunhos em dia.
pub(crate) fn publish(s: &mut State) {
    if !s.drafts.is_empty() {
        let stale: Vec<NodeId> = s
            .drafts
            .iter()
            .filter(|(id, d)| {
                let e = (id.index() < s.doc.len())
                    .then(|| s.doc.element(**id))
                    .flatten();
                e.map_or(true, |e| {
                    shown::date_kind(e) != Some(d.kind) || e.value().unwrap_or("") != d.value()
                })
            })
            .map(|(id, _)| *id)
            .collect();
        for id in stale {
            Rc::make_mut(&mut s.drafts).remove(&id);
        }
    }
    shown::set_drafts(s.drafts.clone());
    let part = s.focused.filter(|f| {
        !s.frames.inactive
            && s.doc
                .element(*f)
                .is_some_and(|e| shown::date_kind(e).is_some() && !shown::disabled(&s.doc, *f))
    });
    shown::set_part(part.map(|f| (f, s.date_part)));
}

// ---------------------------------------------------------------- seletor

/// Pede à janela o seletor do campo.
pub(crate) fn ask_picker(s: &mut State, id: NodeId) {
    if locked(s, id) {
        return;
    }
    let menu = s.doc.is_tag(id, "select");
    let kind = if menu {
        "select".to_string()
    } else {
        input_type(s, id)
    };
    if Kind::of(&kind).is_none() && kind != "color" && !menu {
        return;
    }
    let options = if menu {
        crate::select::menu_of(s, id)
    } else {
        Vec::new()
    };
    let b = crate::geom::rect_in_sync(s, id).unwrap_or_default();
    let shift = if b.fixed { (0.0, 0.0) } else { s.scroll };
    let attr = |n: &str| {
        let v = s.doc.element(id).and_then(|e| e.attr(n));
        v.unwrap_or("").chars().take(64).collect::<String>()
    };
    s.picker_ask = Some(PickerAsk {
        node: id.0,
        value: if menu { String::new() } else { value_of(s, id) },
        options,
        min: attr("min"),
        max: attr("max"),
        step: attr("step"),
        rect: Rect::new(b.x - shift.0, b.y - shift.1, b.w, b.h),
        kind,
    });
}

/// Aplica uma escolha do seletor (ou uma data colada).
fn pick(rt: &mut Runtime, id: NodeId, value: &str, done: bool) {
    if crate::media_ui::picked(rt, id, value) {
        return;
    }
    if with(|s| id.index() < s.doc.len() && crate::select::enabled_at(s, id) == Some(id)) {
        crate::select::picked(rt, id, value);
        return;
    }
    let change = with(|s| {
        let alive = id.index() < s.doc.len() && s.doc.is_connected(id) && !locked(s, id);
        if !alive || !s.doc.is_tag(id, "input") {
            return None;
        }
        let ty = input_type(s, id);
        if Kind::of(&ty).is_none() && ty != "color" {
            return None;
        }
        let v = sanitize(s, id, value);
        let changed = v != value_of(s, id) || s.drafts.contains_key(&id);
        Rc::make_mut(&mut s.drafts).remove(&id);
        if changed {
            s.doc.touch_node(id);
            s.dirty_value = Some(id);
            crate::typed::note(s, id);
        }
        Some((v, changed))
    });
    let Some((v, changed)) = change else { return };
    if changed {
        dom::set_editable_text(rt, id, &v);
        dom::fire(rt, Target::Node(id), "input", true);
    }
    let pending = done
        && with(|s| {
            let mine = s.dirty_value == Some(id);
            if mine {
                s.dirty_value = None;
            }
            mine
        });
    if pending {
        dom::fire(rt, Target::Node(id), "change", true);
    }
}

// ------------------------------------------------------------ para o JS

pub(crate) fn js_open_picker(rt: &mut Runtime, _: Value, args: &[Value]) -> Result<Value, Value> {
    let id = dom::node_arg(rt, args, 0)?;
    with(|s| ask_picker(s, id));
    Ok(Value::Undefined)
}

/// `N.validity(el)`: os problemas do campo, um bit por membro de
/// `ValidityState`, na ordem de `VALIDITY`.
pub(crate) fn js_validity(rt: &mut Runtime, _: Value, args: &[Value]) -> Result<Value, Value> {
    let id = dom::node_arg(rt, args, 0)?;
    let bits = with(|s| {
        shown::set_drafts(s.drafts.clone());
        rush_style::validity::problems(&s.doc, id)
    });
    Ok(Value::Number(bits.into()))
}

pub(crate) fn js_will_validate(rt: &mut Runtime, _: Value, args: &[Value]) -> Result<Value, Value> {
    let id = dom::node_arg(rt, args, 0)?;
    let yes = with(|s| rush_style::validity::will_validate(&s.doc, id));
    Ok(Value::Bool(yes))
}

/// `N.hasControl(el, estado)` e `N.setControl(el, estado, ligado)`: ver
/// `rush_dom::Control`.
pub(crate) fn js_has_control(rt: &mut Runtime, _: Value, args: &[Value]) -> Result<Value, Value> {
    let id = dom::node_arg(rt, args, 0)?;
    let flag = control_flag(args);
    Ok(Value::Bool(with(|s| s.doc.control(id).has(flag))))
}

pub(crate) fn js_set_control(rt: &mut Runtime, _: Value, args: &[Value]) -> Result<Value, Value> {
    let id = dom::node_arg(rt, args, 0)?;
    let flag = control_flag(args);
    let on = matches!(args.get(2), Some(Value::Bool(true)));
    with(|s| s.doc.set_control(id, flag, on));
    Ok(Value::Undefined)
}

fn control_flag(args: &[Value]) -> u8 {
    match args.get(1) {
        Some(Value::Number(n)) => *n as u8,
        _ => 0,
    }
}

/// As conferências que os campos pedem ao motor de JS e à rede.
pub(crate) const CHECKS: rush_style::validity::Checks = rush_style::validity::Checks {
    pattern: rush_js::pattern_matches,
    url: |s| crate::url::Url::parse(s).is_some(),
};

pub(crate) fn js_default(rt: &mut Runtime, _: Value, args: &[Value]) -> Result<Value, Value> {
    let id = dom::node_arg(rt, args, 0)?;
    let v = with(|s| default_of(s, id));
    Ok(dom::js_str(rt, &v))
}

/// `defaultValue = x`.
pub(crate) fn js_set_default(rt: &mut Runtime, _: Value, args: &[Value]) -> Result<Value, Value> {
    let id = dom::node_arg(rt, args, 0)?;
    let v = dom::str_arg(rt, args, 1)?;
    dom::set_attr(rt, id, "value", &v);
    Ok(Value::Undefined)
}
