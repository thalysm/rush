//! "Voltar" devolve o que estava preenchido (HTML, "restore persisted
//! state"). Ficam de fora senhas, cartões, `hidden`, arquivos e o que a
//! página pediu para não guardar (`autocomplete="off"`, no campo ou no
//! formulário).

use std::collections::HashMap;

use rush_dom::NodeId;
use rush_engine::Page;
use rush_ipc::{FormState, MAX_FORM_BYTES, MAX_FORM_FIELDS, MAX_FORM_KEY};
use rush_js::Runtime;

use crate::state::{with, State};
use crate::{dom, fields, WebRuntime};

impl WebRuntime {
    /// Os campos que não estão como a página os fez.
    pub fn form_state(&mut self, page: &mut Page) -> FormState {
        self.inside(page, |_| with(|s| collect(s)))
    }

    /// Põe de volta o que foi guardado, sem avisar a página (como nos
    /// outros navegadores). Devolve o que ainda não tem campo.
    pub fn restore_form(&mut self, page: &mut Page, form: FormState) -> FormState {
        self.inside(page, |rt| apply(rt, form))
    }
}

/// O campo pode ser guardado: qual tipo ele é.
fn kind(s: &State, id: NodeId) -> Option<String> {
    let e = s.doc.element(id)?;
    let ty = match &*e.tag {
        "select" | "textarea" => e.tag.to_string(),
        "input" => match dom::input_type(s, id).as_str() {
            "password" | "hidden" | "file" | "submit" | "button" | "reset" | "image" => {
                return None
            }
            t => t.to_string(),
        },
        _ => return None,
    };
    // "Mostrar senha" troca o tipo; continua sendo uma senha.
    if s.autofill.was_password(id) {
        return None;
    }
    let mut auto = e.attr("autocomplete").map(str::to_ascii_lowercase);
    if auto.is_none() {
        let mut up = s.doc.parent(id);
        while let Some(p) = up.filter(|&p| !s.doc.is_tag(p, "form")) {
            up = s.doc.parent(p);
        }
        let form = up.and_then(|f| s.doc.element(f));
        auto = form
            .and_then(|f| f.attr("autocomplete"))
            .map(str::to_ascii_lowercase);
    }
    let private = |t: &str| t == "off" || t.starts_with("cc-") || t == "one-time-code";
    let keep = !auto.is_some_and(|a| a.split_ascii_whitespace().any(private));
    keep.then_some(ty)
}

/// Os campos na ordem do documento, com o nome que os acha de novo: tipo,
/// nome e a vez entre os iguais.
fn controls(s: &State) -> Vec<(String, NodeId)> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut out = Vec::new();
    for id in s.doc.descendants(NodeId::ROOT) {
        let Some(ty) = kind(s, id) else { continue };
        let e = s.doc.element(id);
        let name = e.and_then(|e| e.attr("name").or(e.attr("id")));
        let base = format!("{ty}|{}", name.unwrap_or(""));
        if base.len() > MAX_FORM_KEY - 12 {
            continue;
        }
        let n = seen.entry(base.clone()).or_default();
        out.push((format!("{base}|{n}"), id));
        *n += 1;
        if out.len() >= MAX_FORM_FIELDS {
            break;
        }
    }
    out
}

pub(crate) fn is_check(s: &State, id: NodeId) -> bool {
    s.doc.is_tag(id, "input") && matches!(&*dom::input_type(s, id), "checkbox" | "radio")
}

/// Valores das opções escolhidas, um por linha.
fn chosen(s: &State, id: NodeId, on: &dyn Fn(NodeId) -> bool) -> String {
    let values = dom::options_of(s, id).into_iter().filter(|o| on(*o));
    let values: Vec<String> = values
        .map(|o| dom::option_value(s, o).replace('\n', " "))
        .collect();
    values.join("\n")
}

/// O valor do campo, se não é o de fábrica.
pub(crate) fn changed(s: &State, id: NodeId) -> Option<String> {
    let has = |id: NodeId, a: &str| s.doc.element(id).is_some_and(|e| e.attr(a).is_some());
    if is_check(s, id) {
        let on = s.doc.is_on(id);
        return (on != has(id, "checked")).then(|| if on { "1" } else { "0" }.to_string());
    }
    if s.doc.is_tag(id, "select") {
        let now = chosen(s, id, &|o| s.doc.is_on(o));
        return (now != chosen(s, id, &|o| has(o, "selected"))).then_some(now);
    }
    let now = dom::editable_text(s, id);
    let made = if s.doc.is_tag(id, "textarea") {
        s.doc.text_content(id)
    } else {
        fields::default_of(s, id)
    };
    (now != made).then_some(now)
}

fn collect(s: &State) -> FormState {
    let mut left = MAX_FORM_BYTES;
    let mut out = Vec::new();
    for (key, id) in controls(s) {
        let Some(v) = changed(s, id).filter(|v| v.len() <= left) else {
            continue;
        };
        left -= v.len();
        out.push((key, v));
    }
    FormState(out)
}

fn apply(rt: &mut Runtime, form: FormState) -> FormState {
    let at: HashMap<String, NodeId> = with(|s| controls(s).into_iter().collect());
    let mut rest = Vec::new();
    for (key, value) in form.0 {
        match at.get(&key) {
            Some(&id) => put(rt, id, &value),
            None => rest.push((key, value)),
        }
    }
    FormState(rest)
}

fn put(rt: &mut Runtime, id: NodeId, value: &str) {
    let text = with(|s| {
        if is_check(s, id) {
            s.doc.set_on(id, Some(value == "1"));
            return false;
        }
        if s.doc.is_tag(id, "select") {
            let want: Vec<&str> = value.split('\n').collect();
            for o in dom::options_of(s, id) {
                let v = dom::option_value(s, o).replace('\n', " ");
                s.doc.set_on(o, Some(want.contains(&&*v)));
            }
            return false;
        }
        // Já preenchido (pela página ou pela pessoa): vale o que está lá.
        changed(s, id).is_none()
    });
    if text {
        dom::set_editable_text(rt, id, value);
    }
}
