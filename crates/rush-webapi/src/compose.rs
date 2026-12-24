//! Texto em composição (IME: japonês, chinês, coreano, acentos do sistema)
//! no campo em foco: o provisório entra no valor como no Chrome, e a página
//! recebe `compositionstart`/`update`/`end` e `input` com `isComposing`.

use rush_dom::NodeId;
use rush_engine::Page;
use rush_js::{Runtime, Value};

use crate::dom;
use crate::state::with;
use crate::wrap::wrap;
use crate::{checkpoint, scripts, WebRuntime};

/// Onde está o texto provisório: `len` caracteres a partir de `start`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Composing {
    pub node: NodeId,
    pub start: usize,
    pub len: usize,
}

impl WebRuntime {
    /// Troca o texto provisório por `text`; `commit` termina a composição
    /// (sem uma em curso, é texto comum).
    pub fn compose(&mut self, page: &mut Page, text: &str, commit: bool) {
        self.inside(page, |rt| {
            compose(rt, text, commit);
            checkpoint(rt);
            scripts::pump(rt);
        });
    }

    /// Caixa do campo em foco (px CSS da janela), para a lista de candidatos
    /// do IME: `(x, y, largura, altura)`.
    pub fn compose_area(&self) -> Option<(f32, f32, f32, f32)> {
        let s = self.st();
        let f = s.focused?;
        if let Some((c, fixed)) = s.edit.caret.filter(|_| s.edit.sel.is_some()) {
            let (x, y) = if fixed { (0.0, 0.0) } else { s.scroll };
            let [dx, dy] = crate::geom::stuck_now(s).shift(f, fixed);
            let (x, y) = (x - dx, y - dy);
            return Some((c.x - x, c.y - y, c.w, c.h));
        }
        let mut b = crate::geom::rect_in(s, f)?;
        if !b.fixed {
            b.x -= s.scroll.0;
            b.y -= s.scroll.1;
        }
        Some((b.x, b.y, b.w, b.h))
    }
}

fn compose(rt: &mut Runtime, text: &str, commit: bool) {
    let Some(node) = with(|s| s.focused.filter(|f| s.doc.is_connected(*f))) else {
        with(|s| s.composing = None);
        return;
    };
    if let Some(root) = with(|s| crate::edit::focused_host(s)) {
        let args = [wrap(rt, root), rt.new_string(text), Value::Bool(commit)];
        dom::call_hook(rt, "composeRich", &args);
        with(|s| {
            crate::edit::reveal(s);
            dom::sync_caret(s);
        });
        return;
    }
    // Datas não têm texto corrido: só o texto pronto conta, como digitado.
    if let Some(kind) = crate::fields::date_kind(node) {
        with(|s| s.composing = None);
        if commit {
            crate::fields::date_text(rt, node, kind, text);
        }
        with(dom::sync_caret);
        return;
    }
    let text = &*with(|s| crate::fields::filter_typed(s, node, text));
    // Digitou ou clicou no meio do caminho: o rascunho já é texto comum.
    let current = with(|s| {
        s.composing.filter(|c| {
            let end = c.start + c.len;
            c.node == node && s.carets.get(&node).map_or(true, |&k| k == (end, end))
        })
    });
    if current.is_none() && text.is_empty() {
        with(|s| s.composing = None);
        return;
    }
    let editable = with(|s| {
        s.doc
            .element(node)
            .is_some_and(|e| e.attr("readonly").is_none() && &*e.tag != "select")
            && dom::is_editable_or_select(&s.doc, node)
    });
    if !editable {
        return;
    }
    if current.is_none() && !commit {
        notify(rt, node, "compositionstart", "");
    }
    // O tratador pode ter mudado o valor ou o foco.
    let next = with(|s| {
        if s.focused != Some(node) || !s.doc.is_connected(node) {
            return None;
        }
        let val = dom::editable_text(s, node);
        let len = val.chars().count();
        let (lo, hi) = match current {
            Some(c) => (c.start.min(len), (c.start + c.len).min(len)),
            None => {
                let (a, b) = s.carets.get(&node).copied().unwrap_or((len, len));
                (a.min(b).min(len), a.max(b).min(len))
            }
        };
        let n = text.chars().count();
        let mut out = String::with_capacity(val.len() + text.len());
        out.extend(val.chars().take(lo));
        out.push_str(text);
        out.extend(val.chars().skip(hi));
        s.carets.insert(node, (lo + n, lo + n));
        s.dirty_value = Some(node);
        crate::typed::note(s, node);
        s.composing = (!commit).then_some(Composing {
            node,
            start: lo,
            len: n,
        });
        Some(out)
    });
    let Some(v) = next else {
        with(|s| s.composing = None);
        return;
    };
    if !commit {
        notify(rt, node, "compositionupdate", text);
    }
    dom::set_editable_text(rt, node, &v);
    let kind = match (commit, current.is_some()) {
        (false, _) => "insertCompositionText",
        // No Chrome o `input` final ainda é o da composição.
        (true, true) => "insertCompositionText",
        (true, false) => "insertText",
    };
    notify(rt, node, kind, text);
    if commit && current.is_some() {
        notify(rt, node, "compositionend", text);
    }
    with(|s| {
        crate::fields::reveal(s, node);
        dom::sync_caret(s);
    });
}

fn notify(rt: &mut Runtime, node: NodeId, kind: &str, data: &str) {
    let t = wrap(rt, node);
    let k = rt.new_string(kind);
    let d = rt.new_string(data);
    let composing = Value::Bool(with(|s| s.composing.is_some()));
    dom::call_hook(rt, "compose", &[t, k, d, composing]);
}
