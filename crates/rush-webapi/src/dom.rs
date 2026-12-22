//! Funções nativas do DOM: `Node`, `Element`, `HTMLElement`, `Document`,
//! `CharacterData`, `DOMTokenList` e o estilo inline.
//!
//! Toda mutação passa por [`insert`] / [`remove`] / [`set_attr`], que
//! registram os `MutationRecord`s e cuidam dos efeitos de conectar elementos
//! ao documento (`<script>` executa, `<link>` e `<style>` mudam as folhas,
//! `<img>` dispara `load`).

use std::rc::Rc;

use rush_css::Selector;
use rush_dom::{Document, NodeData, NodeId};
use rush_js::embed as E;
use rush_js::{Runtime, Value};

use crate::state::{with, DomMutation, MutationRec, State, Target, Task};
use crate::style_decl;
use crate::wrap::{node_list, node_of, this_node, wrap, wrap_opt, TAG_CLASSLIST, TAG_STYLE};

pub(crate) type R = Result<Value, Value>;

#[inline]
pub(crate) fn arg(args: &[Value], i: usize) -> Value {
    args.get(i).copied().unwrap_or(Value::Undefined)
}

/// ToString do JS (erros viram exceção JS).
pub(crate) fn to_str(rt: &mut Runtime, v: Value) -> Result<String, Value> {
    rt.to_rust_string(v).map_err(|e| e.value)
}

pub(crate) fn str_arg(rt: &mut Runtime, args: &[Value], i: usize) -> Result<String, Value> {
    to_str(rt, arg(args, i))
}

/// String ou `null` (para `null`/`undefined`).
pub(crate) fn opt_str(rt: &mut Runtime, v: Value) -> Result<Option<String>, Value> {
    if v.is_nullish() {
        Ok(None)
    } else {
        to_str(rt, v).map(Some)
    }
}

pub(crate) fn js_str(rt: &mut Runtime, s: &str) -> Value {
    rt.new_string(s)
}

pub(crate) fn js_opt_str(rt: &mut Runtime, s: Option<&str>) -> Value {
    match s {
        Some(s) => rt.new_string(s),
        None => Value::Null,
    }
}

/// Cria um `DOMException` (definido no prelúdio) ou, na falta, um TypeError.
pub(crate) fn dom_err(rt: &mut Runtime, name: &str, msg: &str) -> Value {
    let g = rt.global();
    if let Ok(ctor) = rt.get(g, "DOMException") {
        if E::is_callable(rt, ctor) {
            let m = rt.new_string(msg);
            let n = rt.new_string(name);
            if let Ok(v) = rt.construct(ctor, &[m, n]) {
                return v;
            }
        }
    }
    rt.type_error(&format!("{name}: {msg}"))
}

/// Função do objeto de ganchos do prelúdio.
pub(crate) fn hook(rt: &mut Runtime, name: &str) -> Option<Value> {
    let hooks = with(|s| s.hooks.map(|r| rt.rooted(r)))?;
    let f = rt.get(hooks, name).ok()?;
    E::is_callable(rt, f).then_some(f)
}

/// Chama um gancho do prelúdio; erros vão para o relatório.
pub(crate) fn call_hook(rt: &mut Runtime, name: &str, args: &[Value]) -> Value {
    let Some(f) = hook(rt, name) else {
        return Value::Undefined;
    };
    match rt.call(f, Value::Undefined, args) {
        Ok(v) => v,
        Err(e) => {
            crate::report_error(rt, &e);
            Value::Undefined
        }
    }
}

/// Dispara um evento simples (`load`, `error`...) agora.
pub(crate) fn fire(rt: &mut Runtime, target: Target, kind: &str, bubbles: bool) -> bool {
    fire_cancelable(rt, target, kind, bubbles, false)
}

pub(crate) fn fire_cancelable(
    rt: &mut Runtime,
    target: Target,
    kind: &str,
    bubbles: bool,
    cancelable: bool,
) -> bool {
    let t = match target {
        Target::Window => rt.global(),
        Target::Node(n) => wrap(rt, n),
    };
    let k = rt.new_string(kind);
    let v = call_hook(
        rt,
        "fire",
        &[t, k, Value::Bool(bubbles), Value::Bool(cancelable)],
    );
    !matches!(v, Value::Bool(false))
}

// ------------------------------------------------------------- mutações

fn is_fragment(s: &State, id: NodeId) -> bool {
    id != NodeId::ROOT && matches!(s.doc.data(id), NodeData::Document)
}

/// Registra um `MutationRecord` para os observadores interessados.
pub(crate) fn record(s: &mut State, rec: MutationRec) {
    if s.mutation_regs.is_empty() {
        return;
    }
    let mut hits: Vec<(u32, bool)> = Vec::new();
    for reg in &s.mutation_regs {
        let applies = reg.target == rec.target
            || (reg.opts.subtree && s.doc.contains(reg.target, rec.target));
        if !applies {
            continue;
        }
        let o = &reg.opts;
        let (ok, old) = match rec.kind {
            "childList" => (o.child_list, false),
            "attributes" => {
                let name = rec.attr.as_deref().unwrap_or("");
                let pass = o
                    .filter
                    .as_ref()
                    .map_or(true, |f| f.iter().any(|x| x == name));
                (o.attributes && pass, o.attr_old)
            }
            _ => (o.character_data, o.cdata_old),
        };
        if ok {
            match hits.iter_mut().find(|h| h.0 == reg.observer) {
                Some(h) => h.1 |= old,
                None => hits.push((reg.observer, old)),
            }
        }
    }
    for (obs, old) in hits {
        let mut r = rec.clone();
        if !old {
            r.old = None;
        }
        s.mutation_queues.entry(obs).or_default().push(r);
        if !s.mutation_notify_pending {
            s.mutation_notify_pending = true;
            s.mutation_queue_needed = true;
        }
    }
}

/// Erro de hierarquia para inserir `node` em `parent` antes de `before`.
fn check_insert(
    s: &State,
    parent: NodeId,
    node: NodeId,
    before: Option<NodeId>,
) -> Option<&'static str> {
    let d = &s.doc;
    let parent_ok = matches!(d.data(parent), NodeData::Element(_) | NodeData::Document);
    if !parent_ok || node == NodeId::ROOT || d.contains(node, parent) {
        return Some("HierarchyRequestError");
    }
    if let Some(b) = before {
        if d.parent(b) != Some(parent) {
            return Some("NotFoundError");
        }
    }
    None
}

/// Insere `node` (ou os filhos, se for fragmento) em `parent` antes de
/// `before`. Valida a hierarquia, registra mutações e roda os efeitos de
/// conexão (scripts, folhas, imagens).
pub(crate) fn insert(
    rt: &mut Runtime,
    parent: NodeId,
    node: NodeId,
    before: Option<NodeId>,
) -> Result<(), Value> {
    if let Some(e) = with(|s| check_insert(s, parent, node, before)) {
        return Err(dom_err(
            rt,
            e,
            "The operation would yield an incorrect node tree.",
        ));
    }
    let connected = with(|s| {
        let nodes: Vec<NodeId> = if is_fragment(s, node) {
            let kids = s.doc.take_children(node);
            if !kids.is_empty() {
                record(
                    s,
                    MutationRec {
                        kind: "childList",
                        target: node,
                        added: Vec::new(),
                        removed: kids.clone(),
                        prev: None,
                        next: None,
                        attr: None,
                        old: None,
                    },
                );
            }
            kids
        } else {
            if let Some(old) = s.doc.parent(node) {
                let (prev, next) = (s.doc.prev_sibling(node), s.doc.next_sibling(node));
                // Reinserir antes do próximo irmão de si mesmo não muda nada.
                if old == parent && (before == Some(node) || (before.is_none() && next.is_none())) {
                    return None;
                }
                s.doc.detach(node);
                record(
                    s,
                    MutationRec {
                        kind: "childList",
                        target: old,
                        added: Vec::new(),
                        removed: vec![node],
                        prev,
                        next,
                        attr: None,
                        old: None,
                    },
                );
            }
            vec![node]
        };
        if nodes.is_empty() {
            return None;
        }
        // `before` pode ter sido o próprio nó movido.
        let before = before.filter(|b| s.doc.parent(*b) == Some(parent));
        let prev = match before {
            Some(b) => s.doc.prev_sibling(b),
            None => s.doc.last_child(parent),
        };
        for &n in &nodes {
            s.doc.insert_before(parent, n, before);
        }
        if s.doc.is_connected(parent) {
            s.record_mutation(DomMutation::Subtree(parent));
        }
        record(
            s,
            MutationRec {
                kind: "childList",
                target: parent,
                added: nodes.clone(),
                removed: Vec::new(),
                prev,
                next: before,
                attr: None,
                old: None,
            },
        );
        s.doc.is_connected(parent).then_some(nodes)
    });
    crate::mo::sched(rt);
    if let Some(nodes) = connected {
        for n in nodes {
            on_connected(rt, n);
        }
    }
    Ok(())
}

/// Tira `node` do pai (se tiver), registrando a mutação.
pub(crate) fn remove(rt: &mut Runtime, node: NodeId) {
    with(|s| {
        let Some(parent) = s.doc.parent(node) else {
            return;
        };
        let was_connected = s.doc.is_connected(parent);
        let (prev, next) = (s.doc.prev_sibling(node), s.doc.next_sibling(node));
        s.doc.detach(node);
        s.removed_since_gc += 1;
        if was_connected {
            s.record_mutation(DomMutation::Subtree(parent));
        }
        record(
            s,
            MutationRec {
                kind: "childList",
                target: parent,
                added: Vec::new(),
                removed: vec![node],
                prev,
                next,
                attr: None,
                old: None,
            },
        );
        if was_connected {
            on_disconnected(s, node);
        }
    });
    crate::mo::sched(rt);
}

/// Troca todos os filhos de `parent` por `nodes`.
pub(crate) fn replace_children(
    rt: &mut Runtime,
    parent: NodeId,
    nodes: Vec<NodeId>,
) -> Result<(), Value> {
    let kids: Vec<NodeId> = with(|s| s.doc.children(parent).collect());
    for k in kids {
        remove(rt, k);
    }
    for n in nodes {
        insert(rt, parent, n, None)?;
    }
    Ok(())
}

/// Efeitos de um nó (e descendentes) passar a fazer parte do documento.
fn on_connected(rt: &mut Runtime, node: NodeId) {
    let found: Vec<(NodeId, String)> = with(|s| {
        let mut v = Vec::new();
        let mut visit = |id: NodeId| {
            if let Some(e) = s.doc.element(id) {
                if matches!(&*e.tag, "script" | "link" | "style" | "img" | "iframe") {
                    v.push((id, e.tag.to_string()));
                }
            }
        };
        visit(node);
        for d in s.doc.descendants(node) {
            visit(d);
        }
        v
    });
    for (id, tag) in found {
        match tag.as_str() {
            "script" => crate::scripts::on_connected(rt, id),
            "link" => crate::sheets::on_link_connected(rt, id),
            "style" => with(|s| {
                s.sheets_dirty = true;
                debug_sheets("<style> conectado");
                s.record_mutation(DomMutation::StyleSheets);
            }),
            "img" => with(|s| queue_img_load(s, id)),
            "iframe" => with(|s| {
                s.tasks.push_back(Task::Event {
                    target: Target::Node(id),
                    kind: "load",
                    bubbles: false,
                })
            }),
            _ => {}
        }
    }
}

fn on_disconnected(s: &mut State, node: NodeId) {
    if let Some(f) = s.focused {
        if s.doc.contains(node, f) {
            s.focused = None;
        }
    }
    let touches_sheets = std::iter::once(node)
        .chain(s.doc.descendants(node))
        .any(|n| matches!(s.doc.tag(n), Some("style" | "link")));
    if touches_sheets {
        s.sheets_dirty = true;
        debug_sheets("<style>/<link> desconectado");
        s.record_mutation(DomMutation::StyleSheets);
    }
}

/// `RUSH_DEBUG_GEOMETRY=1`: por que as folhas de estilo mudaram.
fn debug_sheets(why: &str) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("RUSH_DEBUG_GEOMETRY").is_some()) {
        eprintln!("[dom] folhas de estilo mudaram: {why}");
    }
}

/// O navegador não decodifica imagens aqui (o motor busca depois do
/// layout): um `<img>` com `src` conectado recebe `load` logo, para que
/// componentes que esperam o carregamento (fade-in) apareçam.
fn queue_img_load(s: &mut State, id: NodeId) {
    let has_src = s.doc.element(id).is_some_and(|e| {
        e.attr("src").is_some_and(|v| !v.is_empty()) || e.attr("srcset").is_some()
    });
    // Já há um `load` pendente (ex.: `src` posto antes de inserir): um só.
    let pending = s.tasks.iter().any(
        |t| matches!(t, Task::Event { target: Target::Node(n), kind: "load", .. } if *n == id),
    );
    if has_src && !pending {
        s.tasks.push_back(Task::Event {
            target: Target::Node(id),
            kind: "load",
            bubbles: false,
        });
    }
}

/// Define um atributo registrando a mutação e os efeitos colaterais.
pub(crate) fn set_attr(rt: &mut Runtime, id: NodeId, name: &str, value: &str) {
    let effect = with(|s| {
        let e = s.doc.element(id)?;
        let old = e.attr(name).map(str::to_string);
        if old.as_deref() == Some(value) {
            return None;
        }
        let tag = e.tag.to_string();
        s.doc.set_attr(id, name, value);
        if s.doc.is_connected(id) {
            s.record_mutation(DomMutation::Attr {
                node: id,
                name: name.to_string(),
            });
        }
        record(
            s,
            MutationRec {
                kind: "attributes",
                target: id,
                added: Vec::new(),
                removed: Vec::new(),
                prev: None,
                next: None,
                attr: Some(name.to_string()),
                old,
            },
        );
        Some((tag, s.doc.is_connected(id)))
    });
    crate::mo::sched(rt);
    if let Some((tag, connected)) = effect {
        attr_effects(rt, id, &tag, name, connected);
    }
}

pub(crate) fn remove_attr(rt: &mut Runtime, id: NodeId, name: &str) {
    let effect = with(|s| {
        let e = s.doc.element(id)?;
        let old = e.attr(name).map(str::to_string)?;
        let tag = e.tag.to_string();
        s.doc.remove_attr(id, name);
        if s.doc.is_connected(id) {
            s.record_mutation(DomMutation::Attr {
                node: id,
                name: name.to_string(),
            });
        }
        record(
            s,
            MutationRec {
                kind: "attributes",
                target: id,
                added: Vec::new(),
                removed: Vec::new(),
                prev: None,
                next: None,
                attr: Some(name.to_string()),
                old: Some(old),
            },
        );
        Some((tag, s.doc.is_connected(id)))
    });
    crate::mo::sched(rt);
    if let Some((tag, connected)) = effect {
        attr_effects(rt, id, &tag, name, connected);
    }
}

fn attr_effects(rt: &mut Runtime, id: NodeId, tag: &str, name: &str, connected: bool) {
    if !connected {
        // Imagens carregam mesmo fora do documento (`new Image()`).
        if tag == "img" && matches!(name, "src" | "srcset") {
            with(|s| queue_img_load(s, id));
        }
        return;
    }
    match (tag, name) {
        ("link", "href" | "rel" | "media" | "disabled") => {
            crate::sheets::on_link_connected(rt, id);
            with(|s| {
                s.sheets_dirty = true;
                debug_sheets("atributo de <link>");
                s.record_mutation(DomMutation::StyleSheets);
            });
        }
        ("style", "media") => with(|s| {
            s.sheets_dirty = true;
            debug_sheets("media de <style>");
            s.record_mutation(DomMutation::StyleSheets);
        }),
        ("img", "src" | "srcset") => with(|s| queue_img_load(s, id)),
        ("audio" | "video", "src") => with(|s| media_load(s, id)),
        ("script", "src") => crate::scripts::on_connected(rt, id),
        _ => {}
    }
}

/// Troca o texto de um nó de texto/comentário com registro.
fn set_data(s: &mut State, id: NodeId, text: &str) {
    let old = match s.doc.data(id) {
        NodeData::Text(t) => t.clone(),
        NodeData::Comment(c) => c.to_string(),
        _ => return,
    };
    if old == text {
        return;
    }
    s.doc.set_text(id, text);
    let parent_style = s.doc.parent(id).is_some_and(|p| s.doc.is_tag(p, "style"));
    if parent_style {
        s.sheets_dirty = true;
        debug_sheets("texto de <style>");
        s.record_mutation(DomMutation::StyleSheets);
    } else if s.doc.is_connected(id) {
        let target = s.doc.parent(id).unwrap_or(id);
        s.record_mutation(DomMutation::Subtree(target));
    }
    record(
        s,
        MutationRec {
            kind: "characterData",
            target: id,
            added: Vec::new(),
            removed: Vec::new(),
            prev: None,
            next: None,
            attr: None,
            old: Some(old),
        },
    );
}

/// `textContent = ...` de um elemento/fragmento.
pub(crate) fn set_text_content(rt: &mut Runtime, id: NodeId, text: &str) -> Result<(), Value> {
    let kind = with(|s| match s.doc.data(id) {
        NodeData::Text(_) | NodeData::Comment(_) => {
            set_data(s, id, text);
            0
        }
        NodeData::Element(_) => 1,
        NodeData::Document if id != NodeId::ROOT => 1,
        _ => 0,
    });
    if kind == 0 {
        return Ok(());
    }
    // Atalho comum: um único filho de texto.
    let single = with(|s| {
        let first = s.doc.first_child(id)?;
        (s.doc.next_sibling(first).is_none()
            && matches!(s.doc.data(first), NodeData::Text(_))
            && !text.is_empty())
        .then(|| set_data(s, first, text))
    });
    if single.is_some() {
        return Ok(());
    }
    let new = (!text.is_empty()).then(|| with(|s| s.doc.create(NodeData::Text(text.to_string()))));
    replace_children(rt, id, new.into_iter().collect())
}

/// `innerHTML = ...`: analisa o fragmento e troca os filhos.
pub(crate) fn set_inner_html(rt: &mut Runtime, id: NodeId, html: &str) -> Result<(), Value> {
    let nodes = parse_into_doc(html);
    replace_children(rt, id, nodes)
}

/// Analisa HTML e copia os nós para o documento atual (destacados). Os
/// `<script>` criados assim nunca executam (como no navegador).
pub(crate) fn parse_into_doc(html: &str) -> Vec<NodeId> {
    let frag = rush_html::parse_fragment(html);
    with(|s| {
        let nodes = s.doc.import_children(&frag, NodeId::ROOT);
        for &n in &nodes {
            let mut all = vec![n];
            all.extend(s.doc.descendants(n));
            for d in all {
                if s.doc.is_tag(d, "script") {
                    s.started_scripts.insert(d);
                }
            }
        }
        nodes
    })
}

// ------------------------------------------------------------- seletores

pub(crate) fn selectors(rt: &mut Runtime, src: &str) -> Result<Rc<Vec<Selector>>, Value> {
    if let Some(c) = with(|s| s.selector_cache.get(src).cloned()) {
        return Ok(c);
    }
    // `:scope` vira um atributo posto só durante a busca no elemento de
    // escopo (`with_scope`).
    let cleaned = src.replace(":scope", "[rush-scope]");
    let toks = rush_css::tokenize(&cleaned);
    let list = rush_css::parse_selector_list(&toks);
    if list.is_empty() {
        return Err(dom_err(
            rt,
            "SyntaxError",
            &format!("'{src}' is not a valid selector."),
        ));
    }
    let rc = Rc::new(list);
    with(|s| {
        if s.selector_cache.len() > 512 {
            s.selector_cache.clear();
        }
        s.selector_cache.insert(src.to_string(), rc.clone());
    });
    Ok(rc)
}

fn matches_any(s: &State, sels: &[Selector], id: NodeId) -> bool {
    s.doc.element(id).is_some()
        && sels
            .iter()
            .any(|sel| rush_style::matches_selector(&s.doc, sel, id))
}

/// Roda `f` com o elemento de escopo marcado para `:scope` (o elemento
/// raiz quando o escopo é o documento). A marca não conta como mutação.
fn with_scope<T>(s: &mut State, src: &str, scope: NodeId, f: impl FnOnce(&State) -> T) -> T {
    let el = if s.doc.element(scope).is_some() {
        Some(scope)
    } else {
        s.doc.element_children(scope).next()
    };
    let mark = src.contains(":scope") && el.is_some();
    if let (true, Some(e)) = (mark, el) {
        if let Some(d) = s.doc.element_mut_untracked(e) {
            d.attrs.push(rush_dom::Attr {
                name: "rush-scope".into(),
                value: "".into(),
            });
        }
    }
    let r = f(s);
    if let (true, Some(e)) = (mark, el) {
        if let Some(d) = s.doc.element_mut_untracked(e) {
            d.attrs.pop();
        }
    }
    r
}

pub(crate) fn query(
    rt: &mut Runtime,
    root: NodeId,
    src: &str,
    all: bool,
) -> Result<Vec<NodeId>, Value> {
    let sels = selectors(rt, src)?;
    Ok(with(|s| {
        with_scope(s, src, root, |s| {
            let mut out = Vec::new();
            for d in s.doc.descendants(root) {
                if d != root && matches_any(s, &sels, d) {
                    out.push(d);
                    if !all {
                        break;
                    }
                }
            }
            out
        })
    }))
}

pub(crate) fn element_by_id(s: &mut State, id: &str) -> Option<NodeId> {
    let epoch = s.doc.epoch();
    if s.id_index.as_ref().map(|(e, _)| *e) != Some(epoch) {
        let mut map = std::collections::HashMap::new();
        for d in s.doc.descendants(NodeId::ROOT) {
            if let Some(v) = s.doc.element(d).and_then(|e| e.id()) {
                map.entry(v.to_string()).or_insert(d);
            }
        }
        s.id_index = Some((epoch, map));
    }
    s.id_index.as_ref().and_then(|(_, m)| m.get(id).copied())
}

// ------------------------------------------------------------ Node

fn node_type(s: &State, id: NodeId) -> u32 {
    match s.doc.data(id) {
        NodeData::Element(_) => 1,
        NodeData::Text(_) => 3,
        NodeData::Comment(_) => 8,
        NodeData::Document if id == NodeId::ROOT => 9,
        NodeData::Document => 11,
        NodeData::Doctype(_) => 10,
    }
}

fn tag_name(s: &State, id: NodeId) -> String {
    match s.doc.data(id) {
        NodeData::Element(e) => {
            if crate::wrap::is_svg(&s.doc, id) || e.tag.contains(':') {
                e.tag.to_string()
            } else {
                e.tag.to_ascii_uppercase()
            }
        }
        NodeData::Text(_) => "#text".into(),
        NodeData::Comment(_) => "#comment".into(),
        NodeData::Document if id == NodeId::ROOT => "#document".into(),
        NodeData::Document => "#document-fragment".into(),
        NodeData::Doctype(n) => n
            .split_ascii_whitespace()
            .next()
            .unwrap_or("html")
            .to_string(),
    }
}

fn get_node_type(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    Ok(Value::Number(with(|s| node_type(s, id)) as f64))
}

fn get_node_name(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let n = with(|s| tag_name(s, id));
    Ok(js_str(rt, &n))
}

fn get_node_value(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let v = with(|s| match s.doc.data(id) {
        NodeData::Text(t) => Some(t.clone()),
        NodeData::Comment(c) => Some(c.to_string()),
        _ => None,
    });
    Ok(js_opt_str(rt, v.as_deref()))
}

fn set_node_value(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let v = opt_str(rt, arg(args, 0))?.unwrap_or_default();
    with(|s| set_data(s, id, &v));
    Ok(Value::Undefined)
}

fn get_text_content(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    if id == NodeId::ROOT {
        return Ok(Value::Null);
    }
    let t = with(|s| s.doc.text_content(id));
    Ok(js_str(rt, &t))
}

fn set_text_content_fn(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let v = opt_str(rt, arg(args, 0))?.unwrap_or_default();
    set_text_content(rt, id, &v)?;
    Ok(Value::Undefined)
}

macro_rules! nav_getter {
    ($name:ident, |$s:ident, $id:ident| $body:expr) => {
        fn $name(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
            let $id = this_node(rt, this)?;
            let r: Option<NodeId> = with(|$s| $body);
            Ok(wrap_opt(rt, r))
        }
    };
}

nav_getter!(get_parent_node, |s, id| s.doc.parent(id));
nav_getter!(get_parent_element, |s, id| s
    .doc
    .parent(id)
    .filter(|&p| s.doc.element(p).is_some()));
nav_getter!(get_first_child, |s, id| s.doc.first_child(id));
nav_getter!(get_last_child, |s, id| s.doc.last_child(id));
nav_getter!(get_next_sibling, |s, id| s.doc.next_sibling(id));
nav_getter!(get_prev_sibling, |s, id| s.doc.prev_sibling(id));
nav_getter!(get_first_element_child, |s, id| s
    .doc
    .element_children(id)
    .next());
nav_getter!(get_last_element_child, |s, id| s
    .doc
    .element_children(id)
    .last());
nav_getter!(get_next_element_sibling, |s, id| s
    .doc
    .next_element_sibling(id));
nav_getter!(get_prev_element_sibling, |s, id| s
    .doc
    .prev_element_sibling(id));
nav_getter!(get_owner_document, |_s, id| (id != NodeId::ROOT)
    .then_some(NodeId::ROOT));

fn get_child_nodes(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let kids: Vec<NodeId> = with(|s| s.doc.children(id).collect());
    Ok(node_list(rt, &kids))
}

fn get_children(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let kids: Vec<NodeId> = with(|s| s.doc.element_children(id).collect());
    Ok(node_list(rt, &kids))
}

fn get_child_element_count(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    Ok(Value::Number(
        with(|s| s.doc.element_children(id).count()) as f64
    ))
}

fn get_is_connected(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    Ok(Value::Bool(with(|s| s.doc.is_connected(id))))
}

fn get_base_uri(rt: &mut Runtime, _this: Value, _: &[Value]) -> R {
    let u = with(|s| s.url.href());
    Ok(js_str(rt, &u))
}

fn has_child_nodes(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    Ok(Value::Bool(with(|s| s.doc.first_child(id).is_some())))
}

fn node_arg(rt: &mut Runtime, args: &[Value], i: usize) -> Result<NodeId, Value> {
    node_of(rt, arg(args, i)).ok_or_else(|| {
        rt.type_error("Failed to execute on 'Node': parameter is not of type 'Node'.")
    })
}

fn append_child(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let child = node_arg(rt, args, 0)?;
    insert(rt, id, child, None)?;
    Ok(arg(args, 0))
}

fn insert_before(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let child = node_arg(rt, args, 0)?;
    let before = node_of(rt, arg(args, 1));
    insert(rt, id, child, before)?;
    Ok(arg(args, 0))
}

fn remove_child(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let child = node_arg(rt, args, 0)?;
    if with(|s| s.doc.parent(child)) != Some(id) {
        return Err(dom_err(
            rt,
            "NotFoundError",
            "The node to be removed is not a child of this node.",
        ));
    }
    remove(rt, child);
    Ok(arg(args, 0))
}

fn replace_child(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let new = node_arg(rt, args, 0)?;
    let old = node_arg(rt, args, 1)?;
    if with(|s| s.doc.parent(old)) != Some(id) {
        return Err(dom_err(
            rt,
            "NotFoundError",
            "The node to be replaced is not a child of this node.",
        ));
    }
    if new != old {
        let next = with(|s| s.doc.next_sibling(old)).filter(|&n| n != new);
        remove(rt, old);
        insert(rt, id, new, next)?;
    }
    Ok(arg(args, 1))
}

fn clone_node(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let deep = rt_bool(rt, arg(args, 0));
    let c = with(|s| s.doc.clone_node(id, deep));
    Ok(wrap(rt, c))
}

fn contains(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let Some(other) = node_of(rt, arg(args, 0)) else {
        return Ok(Value::Bool(false));
    };
    Ok(Value::Bool(with(|s| s.doc.contains(id, other))))
}

fn get_root_node(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let composed = option_flag(rt, args, "composed");
    let r = with(|s| {
        let mut r = s.doc.root_of(id);
        while let Some(h) = composed.then(|| host_of(&s.doc, r)).flatten() {
            r = s.doc.root_of(h);
        }
        r
    });
    Ok(wrap(rt, r))
}

/// Opção booleana do primeiro argumento (`{ composed: true }`).
fn option_flag(rt: &mut Runtime, args: &[Value], name: &str) -> bool {
    let o = arg(args, 0);
    matches!(o, Value::Object(_)) && matches!(rt.get(o, name), Ok(Value::Bool(true)))
}

fn host_of(doc: &Document, root: NodeId) -> Option<NodeId> {
    doc.shadows().iter().find(|s| *s.1 == root).map(|s| *s.0)
}

/// `assignedNodes({flatten})`: sem nada atribuído, `flatten` devolve o
/// conteúdo alternativo; `<slot>` dentro de `<slot>` é aberto.
fn assigned_ids(rt: &mut Runtime, this: Value, args: &[Value]) -> Result<Vec<NodeId>, Value> {
    fn flat(doc: &Document, slot: NodeId, out: &mut Vec<NodeId>, depth: u32) {
        let mut ids = doc.assigned(slot);
        if ids.is_empty() {
            ids = doc.children(slot).collect();
        }
        for n in ids {
            if depth < 32 && doc.is_tag(n, "slot") && host_of(doc, doc.root_of(n)).is_some() {
                flat(doc, n, out, depth + 1);
            } else {
                out.push(n);
            }
        }
    }
    let id = this_node(rt, this)?;
    let flatten = option_flag(rt, args, "flatten");
    Ok(with(|s| {
        if !flatten {
            return s.doc.assigned(id);
        }
        let mut out = Vec::new();
        if host_of(&s.doc, s.doc.root_of(id)).is_some() {
            flat(&s.doc, id, &mut out, 0);
        }
        out
    }))
}

fn assigned_nodes(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let ids = assigned_ids(rt, this, args)?;
    let vals: Vec<Value> = ids.iter().map(|n| wrap(rt, *n)).collect();
    Ok(rt.new_array(&vals))
}

fn assigned_elements(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let mut ids = assigned_ids(rt, this, args)?;
    with(|s| ids.retain(|n| s.doc.element(*n).is_some()));
    let vals: Vec<Value> = ids.iter().map(|n| wrap(rt, *n)).collect();
    Ok(rt.new_array(&vals))
}

fn get_assigned_slot(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let slot = with(|s| {
        let root = s.doc.shadow_root(s.doc.parent(id)?)?;
        let slot = s.doc.descendants(root).find(|n| s.doc.assigned(*n).contains(&id));
        slot
    });
    Ok(match slot {
        Some(n) => wrap(rt, n),
        None => Value::Null,
    })
}

fn is_same_node(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    Ok(Value::Bool(node_of(rt, arg(args, 0)) == Some(id)))
}

fn is_equal_node(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let Some(o) = node_of(rt, arg(args, 0)) else {
        return Ok(Value::Bool(false));
    };
    let eq =
        with(|s| rush_html::serialize_node(&s.doc, id) == rush_html::serialize_node(&s.doc, o));
    Ok(Value::Bool(eq))
}

/// Posição do nó numa travessia em pré-ordem a partir da raiz.
fn tree_order(s: &State, id: NodeId) -> Vec<usize> {
    let mut path = Vec::new();
    let mut cur = id;
    while let Some(p) = s.doc.parent(cur) {
        let idx = s.doc.children(p).position(|c| c == cur).unwrap_or(0);
        path.push(idx);
        cur = p;
    }
    path.reverse();
    path
}

fn compare_document_position(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let a = this_node(rt, this)?;
    let b = node_arg(rt, args, 0)?;
    let v = with(|s| {
        if a == b {
            return 0;
        }
        if s.doc.root_of(a) != s.doc.root_of(b) {
            return 1 | 32 | if a.0 < b.0 { 4 } else { 2 };
        }
        if s.doc.contains(a, b) {
            return 16 | 4;
        }
        if s.doc.contains(b, a) {
            return 8 | 2;
        }
        if tree_order(s, b) > tree_order(s, a) {
            4
        } else {
            2
        }
    });
    Ok(Value::Number(v as f64))
}

fn normalize(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    // Funde textos adjacentes e remove os vazios.
    let all: Vec<NodeId> = with(|s| std::iter::once(id).chain(s.doc.descendants(id)).collect());
    for n in all {
        loop {
            let action = with(|s| {
                let kids: Vec<NodeId> = s.doc.children(n).collect();
                for w in kids.windows(2) {
                    if let (NodeData::Text(a), NodeData::Text(b)) =
                        (s.doc.data(w[0]), s.doc.data(w[1]))
                    {
                        let joined = format!("{a}{b}");
                        set_data(s, w[0], &joined);
                        return Some(w[1]);
                    }
                }
                kids.into_iter()
                    .find(|&k| matches!(s.doc.data(k), NodeData::Text(t) if t.is_empty()))
            });
            match action {
                Some(r) => remove(rt, r),
                None => break,
            }
        }
    }
    Ok(Value::Undefined)
}

pub(crate) fn rt_bool(rt: &Runtime, v: Value) -> bool {
    match v {
        Value::Undefined | Value::Null => false,
        Value::Bool(b) => b,
        Value::Number(n) => n != 0.0 && !n.is_nan(),
        Value::String(_) => rt.string_value(v).is_some_and(|s| !s.is_empty()),
        _ => true,
    }
}

// ------------------------------------------- ParentNode / ChildNode

/// Converte argumentos de `append`/`before`... (nós ou strings) em nós.
fn nodes_from_args(rt: &mut Runtime, args: &[Value]) -> Result<Vec<NodeId>, Value> {
    let mut out = Vec::with_capacity(args.len());
    for &a in args {
        match node_of(rt, a) {
            Some(n) => out.push(n),
            None => {
                let t = to_str(rt, a)?;
                out.push(with(|s| s.doc.create(NodeData::Text(t))));
            }
        }
    }
    Ok(out)
}

fn append(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    for n in nodes_from_args(rt, args)? {
        insert(rt, id, n, None)?;
    }
    Ok(Value::Undefined)
}

fn prepend(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let first = with(|s| s.doc.first_child(id));
    for n in nodes_from_args(rt, args)? {
        insert(rt, id, n, first)?;
    }
    Ok(Value::Undefined)
}

fn replace_children_fn(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let nodes = nodes_from_args(rt, args)?;
    replace_children(rt, id, nodes)?;
    Ok(Value::Undefined)
}

fn before(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let nodes = nodes_from_args(rt, args)?;
    let Some(parent) = with(|s| s.doc.parent(id)) else {
        return Ok(Value::Undefined);
    };
    for n in nodes {
        insert(rt, parent, n, Some(id))?;
    }
    Ok(Value::Undefined)
}

fn after(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let nodes = nodes_from_args(rt, args)?;
    let Some(parent) = with(|s| s.doc.parent(id)) else {
        return Ok(Value::Undefined);
    };
    let next = with(|s| s.doc.next_sibling(id));
    for n in nodes {
        insert(rt, parent, n, next)?;
    }
    Ok(Value::Undefined)
}

fn replace_with(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let nodes = nodes_from_args(rt, args)?;
    let Some(parent) = with(|s| s.doc.parent(id)) else {
        return Ok(Value::Undefined);
    };
    let next = with(|s| s.doc.next_sibling(id));
    remove(rt, id);
    for n in nodes {
        let next = next.filter(|&x| with(|s| s.doc.parent(x)) == Some(parent));
        insert(rt, parent, n, next)?;
    }
    Ok(Value::Undefined)
}

fn remove_self(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    remove(rt, id);
    Ok(Value::Undefined)
}

fn query_selector(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let sel = str_arg(rt, args, 0)?;
    let r = query(rt, id, &sel, false)?;
    Ok(wrap_opt(rt, r.first().copied()))
}

fn query_selector_all(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let sel = str_arg(rt, args, 0)?;
    let r = query(rt, id, &sel, true)?;
    Ok(node_list(rt, &r))
}

fn get_by_tag(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let tag = str_arg(rt, args, 0)?.to_ascii_lowercase();
    let r: Vec<NodeId> = with(|s| {
        s.doc
            .descendants(id)
            .filter(|&d| s.doc.tag(d).is_some_and(|t| tag == "*" || t == tag))
            .collect()
    });
    Ok(node_list(rt, &r))
}

/// `getElementsByTagNameNS(ns, localName)`: o documento não guarda
/// namespaces (o XML passa pelo parser de HTML), então casa pelo nome local
/// — a parte depois do prefixo, como em `soap:Envelope` — e qualquer `ns`
/// vale como `*`.
fn get_by_tag_ns(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let local = str_arg(rt, args, 1)?.to_ascii_lowercase();
    let r: Vec<NodeId> = with(|s| {
        s.doc
            .descendants(id)
            .filter(|&d| {
                s.doc.tag(d).is_some_and(|t| {
                    local == "*" || t.rsplit(':').next().is_some_and(|l| l == local)
                })
            })
            .collect()
    });
    Ok(node_list(rt, &r))
}

fn get_by_class(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let names = str_arg(rt, args, 0)?;
    let want: Vec<&str> = names.split_ascii_whitespace().collect();
    let r: Vec<NodeId> = with(|s| {
        if want.is_empty() {
            return Vec::new();
        }
        s.doc
            .descendants(id)
            .filter(|&d| {
                s.doc
                    .element(d)
                    .is_some_and(|e| want.iter().all(|w| e.has_class(w)))
            })
            .collect()
    });
    Ok(node_list(rt, &r))
}

// ------------------------------------------------------------ Element

fn el_tag_name(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    get_node_name(rt, this, &[])
}

fn el_local_name(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let t = with(|s| s.doc.tag(id).unwrap_or("").to_string());
    Ok(js_str(rt, &t))
}

fn el_namespace(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let svg = with(|s| crate::wrap::is_svg(&s.doc, id));
    Ok(js_str(
        rt,
        if svg {
            "http://www.w3.org/2000/svg"
        } else {
            "http://www.w3.org/1999/xhtml"
        },
    ))
}

fn attr_name(rt: &mut Runtime, this: Value, args: &[Value]) -> Result<(NodeId, String), Value> {
    let id = this_node(rt, this)?;
    let n = str_arg(rt, args, 0)?;
    // Atributos de elementos HTML são insensíveis a caixa.
    Ok((id, n.to_ascii_lowercase()))
}

fn get_attribute(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let (id, n) = attr_name(rt, this, args)?;
    let v = with(|s| {
        s.doc
            .element(id)
            .and_then(|e| e.attr(&n))
            .map(str::to_string)
    });
    Ok(js_opt_str(rt, v.as_deref()))
}

fn get_attribute_ns(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    get_attribute(rt, this, &args[1.min(args.len())..])
}

fn set_attribute(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let (id, n) = attr_name(rt, this, args)?;
    let v = str_arg(rt, args, 1)?;
    if n.is_empty() || n.contains([' ', '"', '\'', '>', '/', '=']) {
        return Err(dom_err(
            rt,
            "InvalidCharacterError",
            &format!("'{n}' is not a valid attribute name."),
        ));
    }
    set_attr(rt, id, &n, &v);
    Ok(Value::Undefined)
}

fn set_attribute_ns(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let q = str_arg(rt, args, 1)?;
    let v = str_arg(rt, args, 2)?;
    // `xlink:href` → `xlink:href` (mantém o prefixo, como no parser).
    set_attr(rt, id, &q.to_ascii_lowercase(), &v);
    Ok(Value::Undefined)
}

fn remove_attribute(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let (id, n) = attr_name(rt, this, args)?;
    remove_attr(rt, id, &n);
    Ok(Value::Undefined)
}

fn remove_attribute_ns(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    remove_attribute(rt, this, &args[1.min(args.len())..])
}

fn has_attribute(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let (id, n) = attr_name(rt, this, args)?;
    Ok(Value::Bool(with(|s| {
        s.doc.element(id).is_some_and(|e| e.attr(&n).is_some())
    })))
}

fn has_attribute_ns(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    has_attribute(rt, this, &args[1.min(args.len())..])
}

fn has_attributes(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    Ok(Value::Bool(with(|s| {
        s.doc.element(id).is_some_and(|e| !e.attrs.is_empty())
    })))
}

fn toggle_attribute(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let (id, n) = attr_name(rt, this, args)?;
    let has = with(|s| s.doc.element(id).is_some_and(|e| e.attr(&n).is_some()));
    let force = arg(args, 1);
    let want = if force.is_undefined() {
        !has
    } else {
        rt_bool(rt, force)
    };
    if want && !has {
        set_attr(rt, id, &n, "");
    } else if !want && has {
        remove_attr(rt, id, &n);
    }
    Ok(Value::Bool(want))
}

fn get_attribute_names(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let names: Vec<String> = with(|s| {
        s.doc
            .element(id)
            .map(|e| e.attrs.iter().map(|a| a.name.to_string()).collect())
            .unwrap_or_default()
    });
    let vals: Vec<Value> = names.iter().map(|n| rt.new_string(n)).collect();
    Ok(rt.new_array(&vals))
}

/// `attributes`: instantâneo com objetos `{name, value, localName}`.
fn get_attributes(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let attrs: Vec<(String, String)> = with(|s| {
        s.doc
            .element(id)
            .map(|e| {
                e.attrs
                    .iter()
                    .map(|a| (a.name.to_string(), a.value.to_string()))
                    .collect()
            })
            .unwrap_or_default()
    });
    let mut vals = Vec::with_capacity(attrs.len());
    for (n, v) in &attrs {
        let o = rt.new_object();
        let nv = rt.new_string(n);
        let vv = rt.new_string(v);
        E::define_value(rt, o, "name", nv, true);
        E::define_value(rt, o, "localName", nv, true);
        E::define_value(rt, o, "value", vv, true);
        E::define_value(rt, o, "nodeValue", vv, true);
        E::define_value(rt, o, "ownerElement", this, false);
        E::define_value(rt, o, "namespaceURI", Value::Null, false);
        vals.push(o);
    }
    let arr = rt.new_array(&vals);
    for (i, (n, _)) in attrs.iter().enumerate() {
        if !n.chars().all(|c| c.is_ascii_digit()) {
            E::define_value(rt, arr, n, vals[i], false);
        }
    }
    Ok(arr)
}

fn get_id(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    reflect_get_named(rt, this, "id")
}

fn set_id(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let v = str_arg(rt, args, 0)?;
    set_attr(rt, id, "id", &v);
    Ok(Value::Undefined)
}

fn get_class_name(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    reflect_get_named(rt, this, "class")
}

fn set_class_name(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let v = str_arg(rt, args, 0)?;
    set_attr(rt, id, "class", &v);
    Ok(Value::Undefined)
}

fn reflect_get_named(rt: &mut Runtime, this: Value, name: &str) -> R {
    let id = this_node(rt, this)?;
    let v = with(|s| {
        s.doc
            .element(id)
            .and_then(|e| e.attr(name))
            .unwrap_or("")
            .to_string()
    });
    Ok(js_str(rt, &v))
}

fn get_inner_html(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let h = with(|s| rush_html::serialize_children(&s.doc, id));
    Ok(js_str(rt, &h))
}

fn set_inner_html_fn(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let h = opt_str(rt, arg(args, 0))?.unwrap_or_default();
    set_inner_html(rt, id, &h)?;
    Ok(Value::Undefined)
}

fn get_outer_html(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let h = with(|s| rush_html::serialize_node(&s.doc, id));
    Ok(js_str(rt, &h))
}

fn set_outer_html(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let h = str_arg(rt, args, 0)?;
    let Some(parent) = with(|s| s.doc.parent(id)) else {
        return Ok(Value::Undefined);
    };
    let next = with(|s| s.doc.next_sibling(id));
    let nodes = parse_into_doc(&h);
    remove(rt, id);
    for n in nodes {
        insert(rt, parent, n, next)?;
    }
    Ok(Value::Undefined)
}

/// Onde inserir para `insertAdjacent*`: (pai, antes de).
fn adjacent(
    rt: &mut Runtime,
    id: NodeId,
    pos: &str,
) -> Result<Option<(NodeId, Option<NodeId>)>, Value> {
    let r = with(|s| match pos.to_ascii_lowercase().as_str() {
        "beforebegin" => Some(s.doc.parent(id).map(|p| (p, Some(id)))),
        "afterbegin" => Some(Some((id, s.doc.first_child(id)))),
        "beforeend" => Some(Some((id, None))),
        "afterend" => Some(s.doc.parent(id).map(|p| (p, s.doc.next_sibling(id)))),
        _ => None,
    });
    match r {
        Some(v) => Ok(v),
        None => Err(dom_err(
            rt,
            "SyntaxError",
            "Invalid position for insertAdjacent.",
        )),
    }
}

fn insert_adjacent_html(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let pos = str_arg(rt, args, 0)?;
    let html = str_arg(rt, args, 1)?;
    if let Some((parent, before)) = adjacent(rt, id, &pos)? {
        for n in parse_into_doc(&html) {
            insert(rt, parent, n, before)?;
        }
    }
    Ok(Value::Undefined)
}

fn insert_adjacent_element(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let pos = str_arg(rt, args, 0)?;
    let el = node_arg(rt, args, 1)?;
    match adjacent(rt, id, &pos)? {
        Some((parent, before)) => {
            insert(rt, parent, el, before)?;
            Ok(arg(args, 1))
        }
        None => Ok(Value::Null),
    }
}

fn insert_adjacent_text(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let pos = str_arg(rt, args, 0)?;
    let text = str_arg(rt, args, 1)?;
    if let Some((parent, before)) = adjacent(rt, id, &pos)? {
        let t = with(|s| s.doc.create(NodeData::Text(text)));
        insert(rt, parent, t, before)?;
    }
    Ok(Value::Undefined)
}

fn matches(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let sel = str_arg(rt, args, 0)?;
    let sels = selectors(rt, &sel)?;
    Ok(Value::Bool(with(|s| {
        with_scope(s, &sel, id, |s| matches_any(s, &sels, id))
    })))
}

fn closest(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let sel = str_arg(rt, args, 0)?;
    let sels = selectors(rt, &sel)?;
    let r = with(|s| {
        with_scope(s, &sel, id, |s| {
            let mut cur = Some(id);
            while let Some(c) = cur {
                if matches_any(s, &sels, c) {
                    return Some(c);
                }
                cur = s.doc.parent(c);
            }
            None
        })
    });
    Ok(wrap_opt(rt, r))
}

// --------------------------------------------------- foco e geometria

pub(crate) fn is_contenteditable(doc: &rush_dom::Document, id: NodeId) -> bool {
    let mut cur = Some(id);
    while let Some(n) = cur {
        if let Some(e) = doc.element(n) {
            if let Some(v) = e.attr("contenteditable") {
                if v.eq_ignore_ascii_case("false") {
                    return false;
                }
                if v.is_empty()
                    || v.eq_ignore_ascii_case("true")
                    || v.eq_ignore_ascii_case("plaintext-only")
                {
                    return true;
                }
            }
        }
        cur = doc.parent(n);
    }
    false
}

pub(crate) fn is_text_input_type(ty: &str) -> bool {
    !matches!(
        ty.to_ascii_lowercase().as_str(),
        "button"
            | "checkbox"
            | "color"
            | "file"
            | "hidden"
            | "image"
            | "radio"
            | "range"
            | "reset"
            | "submit"
    )
}

pub(crate) fn is_editable_or_select(doc: &rush_dom::Document, id: NodeId) -> bool {
    let Some(e) = doc.element(id) else {
        return false;
    };
    match &*e.tag {
        "textarea" | "select" => e.attr("disabled").is_none(),
        "input" => {
            e.attr("disabled").is_none() && is_text_input_type(e.attr("type").unwrap_or("text"))
        }
        _ => is_contenteditable(doc, id),
    }
}

pub(crate) fn is_focusable(doc: &rush_dom::Document, id: NodeId) -> bool {
    let Some(e) = doc.element(id) else {
        return false;
    };
    if e.attr("disabled").is_some() {
        return false;
    }
    if let Some(ti) = e.attr("tabindex") {
        if ti.trim().parse::<i32>().is_ok() {
            return true;
        }
    }
    match &*e.tag {
        "a" => e.attr("href").is_some(),
        "button" | "select" | "textarea" => true,
        "input" => !e
            .attr("type")
            .is_some_and(|t| t.eq_ignore_ascii_case("hidden")),
        _ => is_contenteditable(doc, id),
    }
}

pub(crate) fn is_tabbable(doc: &rush_dom::Document, id: NodeId) -> Option<i32> {
    let e = doc.element(id)?;
    if e.attr("disabled").is_some() {
        return None;
    }
    if let Some(ti) = e.attr("tabindex") {
        if let Ok(v) = ti.trim().parse::<i32>() {
            return if v < 0 { None } else { Some(v) };
        }
    }
    let ok = match &*e.tag {
        "a" => e.attr("href").is_some(),
        "button" | "select" | "textarea" => true,
        "input" => !e
            .attr("type")
            .is_some_and(|t| t.eq_ignore_ascii_case("hidden")),
        _ => is_contenteditable(doc, id),
    };
    ok.then_some(0)
}

pub(crate) fn editable_text(s: &State, id: NodeId) -> String {
    match s.doc.tag(id) {
        Some("textarea") => s
            .doc
            .element(id)
            .and_then(|e| e.attr("value"))
            .map(str::to_string)
            .unwrap_or_else(|| s.doc.text_content(id)),
        Some("input") => s
            .doc
            .element(id)
            .and_then(|e| e.attr("value"))
            .unwrap_or("")
            .to_string(),
        _ => s.doc.text_content(id),
    }
}

pub(crate) fn set_editable_text(rt: &mut Runtime, id: NodeId, text: &str) {
    let tag = with(|s| s.doc.tag(id).map(str::to_string));
    match tag.as_deref() {
        Some("input") | Some("textarea") => set_attr(rt, id, "value", text),
        _ => {
            let _ = set_text_content(rt, id, text);
        }
    }
}

pub(crate) fn sync_caret(s: &State) {
    let caret = s.focused.and_then(|f| {
        if !s.doc.is_connected(f) {
            return None;
        }
        let e = s.doc.element(f)?;
        let is_text = match &*e.tag {
            "textarea" => true,
            "input" => is_text_input_type(e.attr("type").unwrap_or("text")),
            _ => false,
        };
        if !is_text || e.attr("disabled").is_some() {
            return None;
        }
        let pos = s
            .carets
            .get(&f)
            .map_or_else(|| editable_text(s, f).chars().count(), |(_, c)| *c);
        Some((f, pos))
    });
    rush_style::set_caret(caret);
}

pub(crate) fn set_focus_node(rt: &mut Runtime, target: Option<NodeId>, visible: bool) {
    let (prev, changed_node, prev_dirty) = with(|s| {
        let prev = s.focused;
        if prev == target {
            if s.focus_visible != visible {
                s.focus_visible = visible;
                rush_style::set_focus(target, visible);
                s.doc.touch();
            }
            return (prev, false, None);
        }
        let dirty = prev.filter(|&p| s.dirty_value == Some(p));
        if dirty.is_some() {
            s.dirty_value = None;
        }
        s.focused = target;
        s.focus_visible = visible;
        rush_style::set_focus(target, visible);
        if let Some(id) = target {
            if !s.carets.contains_key(&id) && is_editable_or_select(&s.doc, id) {
                let len = editable_text(s, id).chars().count();
                s.carets.insert(id, (len, len));
            }
        }
        s.doc.touch();
        sync_caret(s);
        (prev, true, dirty)
    });
    if !changed_node {
        return;
    }
    if let Some(p) = prev_dirty {
        if with(|s| s.doc.is_connected(p)) {
            fire(rt, Target::Node(p), "change", true);
        }
    }
    if let Some(p) = prev {
        if with(|s| s.doc.is_connected(p)) {
            fire(rt, Target::Node(p), "blur", false);
            fire(rt, Target::Node(p), "focusout", true);
        }
    }
    if let Some(id) = target {
        if with(|s| s.doc.is_connected(id)) {
            fire(rt, Target::Node(id), "focus", false);
            fire(rt, Target::Node(id), "focusin", true);
        }
    }
}

fn focus(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    if with(|s| s.doc.is_connected(id)) {
        set_focus_node(rt, Some(id), false);
    }
    Ok(Value::Undefined)
}

fn blur(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    if with(|s| s.focused == Some(id)) {
        set_focus_node(rt, None, false);
    }
    Ok(Value::Undefined)
}

fn noop(_: &mut Runtime, _: Value, _: &[Value]) -> R {
    Ok(Value::Undefined)
}

fn ret_false(_: &mut Runtime, _: Value, _: &[Value]) -> R {
    Ok(Value::Bool(false))
}

fn ret_null(_: &mut Runtime, _: Value, _: &[Value]) -> R {
    Ok(Value::Null)
}

fn ret_empty_array(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    Ok(rt.new_array(&[]))
}

// ------------------------------------------------------- CharacterData

fn get_data(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    get_node_value(rt, this, &[])
}

fn get_length(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let n = with(|s| match s.doc.data(id) {
        NodeData::Text(t) => t.encode_utf16().count(),
        NodeData::Comment(c) => c.encode_utf16().count(),
        _ => 0,
    });
    Ok(Value::Number(n as f64))
}

fn char_units(rt: &mut Runtime, id: NodeId) -> Vec<u16> {
    let _ = rt;
    with(|s| match s.doc.data(id) {
        NodeData::Text(t) => t.encode_utf16().collect(),
        NodeData::Comment(c) => c.encode_utf16().collect(),
        _ => Vec::new(),
    })
}

fn set_units(id: NodeId, u: &[u16]) {
    let t = String::from_utf16_lossy(u);
    with(|s| set_data(s, id, &t));
}

pub(crate) fn num_arg(rt: &mut Runtime, args: &[Value], i: usize) -> Result<f64, Value> {
    rt.to_f64(arg(args, i)).map_err(|e| e.value)
}

fn append_data(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let add = str_arg(rt, args, 0)?;
    let mut u = char_units(rt, id);
    u.extend(add.encode_utf16());
    set_units(id, &u);
    Ok(Value::Undefined)
}

fn replace_data_impl(
    rt: &mut Runtime,
    id: NodeId,
    off: f64,
    count: f64,
    data: &str,
) -> Result<(), Value> {
    let mut u = char_units(rt, id);
    let off = off.max(0.0) as usize;
    if off > u.len() {
        return Err(dom_err(
            rt,
            "IndexSizeError",
            "The offset is larger than the data length.",
        ));
    }
    let end = (off + count.max(0.0) as usize).min(u.len());
    u.splice(off..end, data.encode_utf16());
    set_units(id, &u);
    Ok(())
}

fn insert_data(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let off = num_arg(rt, args, 0)?;
    let d = str_arg(rt, args, 1)?;
    replace_data_impl(rt, id, off, 0.0, &d)?;
    Ok(Value::Undefined)
}

fn delete_data(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let off = num_arg(rt, args, 0)?;
    let c = num_arg(rt, args, 1)?;
    replace_data_impl(rt, id, off, c, "")?;
    Ok(Value::Undefined)
}

fn replace_data(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let off = num_arg(rt, args, 0)?;
    let c = num_arg(rt, args, 1)?;
    let d = str_arg(rt, args, 2)?;
    replace_data_impl(rt, id, off, c, &d)?;
    Ok(Value::Undefined)
}

fn substring_data(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let off = num_arg(rt, args, 0)?.max(0.0) as usize;
    let c = num_arg(rt, args, 1)?.max(0.0) as usize;
    let u = char_units(rt, id);
    let off = off.min(u.len());
    let end = (off + c).min(u.len());
    Ok(E::string_from_units(rt, u[off..end].to_vec()))
}

fn split_text(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let off = num_arg(rt, args, 0)?.max(0.0) as usize;
    let u = char_units(rt, id);
    if off > u.len() {
        return Err(dom_err(
            rt,
            "IndexSizeError",
            "The offset is larger than the data length.",
        ));
    }
    let tail = String::from_utf16_lossy(&u[off..]);
    set_units(id, &u[..off]);
    let new = with(|s| s.doc.create(NodeData::Text(tail)));
    if let Some(parent) = with(|s| s.doc.parent(id)) {
        let next = with(|s| s.doc.next_sibling(id));
        insert(rt, parent, new, next)?;
    }
    Ok(wrap(rt, new))
}

fn whole_text(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    get_node_value(rt, this, &[])
}

// ------------------------------------------------------------ Document

fn doc_element(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    let r = with(|s| s.doc.document_element());
    Ok(wrap_opt(rt, r))
}

fn doc_head(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    let r = with(|s| {
        let html = s.doc.document_element()?;
        s.doc
            .element_children(html)
            .find(|&c| s.doc.is_tag(c, "head"))
    });
    Ok(wrap_opt(rt, r))
}

fn doc_body(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    let r = with(|s| s.doc.body());
    Ok(wrap_opt(rt, r))
}

fn doc_title(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    let t = with(|s| s.doc.title().unwrap_or_default());
    Ok(js_str(rt, &t))
}

fn doc_set_title(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let t = str_arg(rt, args, 0)?;
    let el = with(|s| s.doc.find_element("title"));
    let el = match el {
        Some(e) => e,
        None => {
            let head = with(|s| {
                let html = s.doc.document_element()?;
                s.doc
                    .element_children(html)
                    .find(|&c| s.doc.is_tag(c, "head"))
            });
            let Some(head) = head else {
                return Ok(Value::Undefined);
            };
            let e = with(|s| s.doc.create_element("title"));
            insert(rt, head, e, None)?;
            e
        }
    };
    set_text_content(rt, el, &t)?;
    Ok(Value::Undefined)
}

fn doc_url(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    let u = with(|s| s.url.href());
    Ok(js_str(rt, &u))
}

fn doc_ready_state(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    let r = with(|s| s.ready_state.as_str());
    Ok(js_str(rt, r))
}

fn doc_compat_mode(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    let q = with(|s| s.doc.quirks);
    Ok(js_str(rt, if q { "BackCompat" } else { "CSS1Compat" }))
}

fn doc_active_element(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    let r = with(|s| {
        s.focused
            .filter(|&f| s.doc.is_connected(f))
            .or_else(|| s.doc.body())
    });
    Ok(wrap_opt(rt, r))
}

fn doc_current_script(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    let r = with(|s| s.current_script);
    Ok(wrap_opt(rt, r))
}

fn doc_doctype(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    let r = with(|s| {
        s.doc
            .children(NodeId::ROOT)
            .find(|&c| matches!(s.doc.data(c), NodeData::Doctype(_)))
    });
    Ok(wrap_opt(rt, r))
}

fn doc_collection(rt: &mut Runtime, sel: &str) -> R {
    let r = query(rt, NodeId::ROOT, sel, true)?;
    Ok(node_list(rt, &r))
}

fn doc_forms(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    doc_collection(rt, "form")
}

fn doc_images(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    doc_collection(rt, "img")
}

fn doc_links(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    doc_collection(rt, "a[href], area[href]")
}

fn doc_scripts(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    doc_collection(rt, "script")
}

fn create_element(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let tag = str_arg(rt, args, 0)?.to_ascii_lowercase();
    if tag.is_empty() || tag.contains([' ', '<', '>', '"', '\'', '/']) {
        return Err(dom_err(
            rt,
            "InvalidCharacterError",
            &format!("The tag name provided ('{tag}') is not a valid name."),
        ));
    }
    let id = with(|s| s.doc.create_element(&tag));
    Ok(wrap(rt, id))
}

fn create_element_ns(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let q = str_arg(rt, args, 1)?;
    let local = q.rsplit(':').next().unwrap_or(&q).to_ascii_lowercase();
    let id = with(|s| s.doc.create_element(&local));
    Ok(wrap(rt, id))
}

fn create_text_node(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let t = str_arg(rt, args, 0)?;
    let id = with(|s| s.doc.create(NodeData::Text(t)));
    Ok(wrap(rt, id))
}

fn create_comment(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let t = str_arg(rt, args, 0)?;
    let id = with(|s| s.doc.create(NodeData::Comment(t.into())));
    Ok(wrap(rt, id))
}

fn create_fragment(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    let id = with(|s| s.doc.create(NodeData::Document));
    Ok(wrap(rt, id))
}

fn get_element_by_id(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let root = this_node(rt, this)?;
    let want = str_arg(rt, args, 0)?;
    let r = with(|s| {
        if root == NodeId::ROOT {
            element_by_id(s, &want)
        } else {
            s.doc
                .descendants(root)
                .find(|&d| s.doc.element(d).and_then(|e| e.id()) == Some(want.as_str()))
        }
    });
    Ok(wrap_opt(rt, r))
}

fn get_elements_by_name(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let want = str_arg(rt, args, 0)?;
    let r: Vec<NodeId> = with(|s| {
        s.doc
            .descendants(NodeId::ROOT)
            .filter(|&d| s.doc.element(d).and_then(|e| e.attr("name")) == Some(want.as_str()))
            .collect()
    });
    Ok(node_list(rt, &r))
}

fn import_node(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let n = node_arg(rt, args, 0)?;
    let deep = rt_bool(rt, arg(args, 1));
    let c = with(|s| s.doc.clone_node(n, deep));
    Ok(wrap(rt, c))
}

fn adopt_node(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let n = node_arg(rt, args, 0)?;
    remove(rt, n);
    Ok(arg(args, 0))
}

fn has_focus(_: &mut Runtime, _: Value, _: &[Value]) -> R {
    Ok(Value::Bool(true))
}

/// `document.write`: durante o carregamento, acrescenta o HTML ao fim do
/// `<body>` (aproximação: o parser não é incremental).
fn doc_write(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let mut html = String::new();
    for &a in args {
        html.push_str(&to_str(rt, a)?);
    }
    let target = with(|s| {
        s.current_script
            .and_then(|c| s.doc.parent(c).map(|p| (p, s.doc.next_sibling(c))))
            .or_else(|| s.doc.body().map(|b| (b, None)))
    });
    if let Some((parent, before)) = target {
        for n in parse_into_doc(&html) {
            insert(rt, parent, n, before)?;
        }
    }
    Ok(Value::Undefined)
}

/// `document.cookie`: o pote de cookies do carregador (só os não `HttpOnly`);
/// sem pote (carregador de teste), uma lista local da página.
fn get_cookie(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    let c = with(|s| {
        if let Some(c) = s.loader.document_cookie(&s.url.href()) {
            return c;
        }
        s.cookies
            .iter()
            .map(|(k, v)| {
                if k.is_empty() {
                    v.clone()
                } else {
                    format!("{k}={v}")
                }
            })
            .collect::<Vec<_>>()
            .join("; ")
    });
    Ok(js_str(rt, &c))
}

fn set_cookie(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let c = str_arg(rt, args, 0)?;
    if with(|s| s.loader.set_document_cookie(&s.url.href(), &c)) {
        return Ok(Value::Undefined);
    }
    let mut parts = c.split(';');
    let first = parts.next().unwrap_or("").trim();
    let (k, v) = first.split_once('=').unwrap_or(("", first));
    let (k, v) = (k.trim().to_string(), v.trim().to_string());
    let expired = parts.any(|p| {
        let p = p.trim().to_ascii_lowercase();
        p.starts_with("max-age=") && p[8..].trim().parse::<f64>().is_ok_and(|n| n <= 0.0)
            || p.starts_with("expires=") && p.contains("1970")
    });
    with(|s| {
        s.cookies.retain(|(ck, _)| *ck != k);
        if !expired {
            s.cookies.push((k, v));
        }
    });
    Ok(Value::Undefined)
}

// -------------------------------------------------------- classList

fn class_list_of(rt: &mut Runtime, this: Value) -> Result<NodeId, Value> {
    match rt.host_data(this) {
        Some((TAG_CLASSLIST, id)) => Ok(NodeId(id as u32)),
        _ => Err(rt.type_error("Illegal invocation")),
    }
}

fn classes(s: &State, id: NodeId) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    if let Some(e) = s.doc.element(id) {
        for c in e.classes() {
            if !v.iter().any(|x| x == c) {
                v.push(c.to_string());
            }
        }
    }
    v
}

fn write_classes(rt: &mut Runtime, id: NodeId, v: &[String]) {
    let had = with(|s| s.doc.element(id).is_some_and(|e| e.attr("class").is_some()));
    if v.is_empty() && !had {
        return;
    }
    set_attr(rt, id, "class", &v.join(" "));
}

fn get_class_list(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    if let Some(v) = with(|s| s.classlist_objs.get(&id).map(|r| rt.rooted(*r))) {
        return Ok(v);
    }
    let proto = with(|s| s.token_list_proto.map(|r| rt.rooted(r)));
    let o = rt.new_host_object(TAG_CLASSLIST, id.0 as u64, proto);
    let r = rt.root(o);
    with(|s| s.classlist_objs.insert(id, r));
    Ok(o)
}

fn tokens_from_args(rt: &mut Runtime, args: &[Value]) -> Result<Vec<String>, Value> {
    let mut v = Vec::new();
    for &a in args {
        let t = to_str(rt, a)?;
        if t.is_empty() {
            return Err(dom_err(
                rt,
                "SyntaxError",
                "The token provided must not be empty.",
            ));
        }
        if t.contains(|c: char| c.is_ascii_whitespace()) {
            return Err(dom_err(
                rt,
                "InvalidCharacterError",
                "The token provided contains HTML space characters.",
            ));
        }
        v.push(t);
    }
    Ok(v)
}

fn cl_add(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = class_list_of(rt, this)?;
    let add = tokens_from_args(rt, args)?;
    let mut v = with(|s| classes(s, id));
    for t in add {
        if !v.contains(&t) {
            v.push(t);
        }
    }
    write_classes(rt, id, &v);
    Ok(Value::Undefined)
}

fn cl_remove(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = class_list_of(rt, this)?;
    let rem = tokens_from_args(rt, args)?;
    let mut v = with(|s| classes(s, id));
    v.retain(|c| !rem.contains(c));
    write_classes(rt, id, &v);
    Ok(Value::Undefined)
}

fn cl_toggle(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = class_list_of(rt, this)?;
    let t = tokens_from_args(rt, &args[..1.min(args.len())])?;
    let Some(t) = t.into_iter().next() else {
        return Err(rt.type_error("1 argument required"));
    };
    let mut v = with(|s| classes(s, id));
    let has = v.contains(&t);
    let force = arg(args, 1);
    let want = if force.is_undefined() {
        !has
    } else {
        rt_bool(rt, force)
    };
    if want && !has {
        v.push(t);
        write_classes(rt, id, &v);
    } else if !want && has {
        v.retain(|c| *c != t);
        write_classes(rt, id, &v);
    }
    Ok(Value::Bool(want))
}

fn cl_contains(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = class_list_of(rt, this)?;
    let t = str_arg(rt, args, 0)?;
    Ok(Value::Bool(with(|s| {
        s.doc.element(id).is_some_and(|e| e.has_class(&t))
    })))
}

fn cl_replace(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = class_list_of(rt, this)?;
    let t = tokens_from_args(rt, &args[..2.min(args.len())])?;
    if t.len() < 2 {
        return Err(rt.type_error("2 arguments required"));
    }
    let mut v = with(|s| classes(s, id));
    let Some(i) = v.iter().position(|c| *c == t[0]) else {
        return Ok(Value::Bool(false));
    };
    if v.contains(&t[1]) {
        v.remove(i);
    } else {
        v[i] = t[1].clone();
    }
    write_classes(rt, id, &v);
    Ok(Value::Bool(true))
}

fn cl_item(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = class_list_of(rt, this)?;
    let i = num_arg(rt, args, 0)?;
    let v = with(|s| classes(s, id));
    let r = (i >= 0.0).then(|| v.get(i as usize)).flatten().cloned();
    Ok(js_opt_str(rt, r.as_deref()))
}

fn cl_length(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = class_list_of(rt, this)?;
    Ok(Value::Number(with(|s| classes(s, id).len()) as f64))
}

fn cl_value(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = class_list_of(rt, this)?;
    let v = with(|s| {
        s.doc
            .element(id)
            .and_then(|e| e.attr("class"))
            .unwrap_or("")
            .to_string()
    });
    Ok(js_str(rt, &v))
}

fn cl_set_value(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = class_list_of(rt, this)?;
    let v = str_arg(rt, args, 0)?;
    set_attr(rt, id, "class", &v);
    Ok(Value::Undefined)
}

fn cl_tokens(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = class_list_of(rt, this)?;
    let v = with(|s| classes(s, id));
    let vals: Vec<Value> = v.iter().map(|c| rt.new_string(c)).collect();
    Ok(rt.new_array(&vals))
}

// ------------------------------------------------------ estilo inline

fn style_of(rt: &mut Runtime, this: Value) -> Result<NodeId, Value> {
    match rt.host_data(this) {
        Some((TAG_STYLE, id)) => Ok(NodeId(id as u32)),
        _ => Err(rt.type_error("Illegal invocation")),
    }
}

fn get_style(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    if let Some(v) = with(|s| s.style_objs.get(&id).map(|r| rt.rooted(*r))) {
        return Ok(v);
    }
    let proto = with(|s| s.style_proto.map(|r| rt.rooted(r)));
    let o = rt.new_host_object(TAG_STYLE, id.0 as u64, proto);
    let r = rt.root(o);
    with(|s| s.style_objs.insert(id, r));
    Ok(o)
}

fn set_style(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let v = str_arg(rt, args, 0)?;
    set_attr(rt, id, "style", &v);
    Ok(Value::Undefined)
}

fn decls(id: NodeId) -> Vec<style_decl::Decl> {
    with(|s| {
        s.doc
            .element(id)
            .and_then(|e| e.attr("style"))
            .map(style_decl::parse)
            .unwrap_or_default()
    })
}

fn write_decls(rt: &mut Runtime, id: NodeId, d: &[style_decl::Decl]) {
    let text = style_decl::serialize(d);
    if text.is_empty() {
        if with(|s| s.doc.element(id).is_some_and(|e| e.attr("style").is_some())) {
            set_attr(rt, id, "style", "");
        }
    } else {
        set_attr(rt, id, "style", &text);
    }
}

pub(crate) fn style_set(rt: &mut Runtime, id: NodeId, name: &str, value: &str, important: bool) {
    let mut d = decls(id);
    style_decl::set(&mut d, name, value, important);
    write_decls(rt, id, &d);
}

fn style_prop_name(rt: &mut Runtime) -> String {
    let i = rt.callee_data().as_number().unwrap_or(-1.0);
    style_decl::PROPERTIES
        .get(i as usize)
        .copied()
        .unwrap_or("")
        .to_string()
}

fn style_prop_get(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = style_of(rt, this)?;
    let name = style_prop_name(rt);
    let v = decls(id)
        .into_iter()
        .find(|d| d.0 == name)
        .map(|d| d.1)
        .unwrap_or_default();
    Ok(js_str(rt, &v))
}

fn style_prop_set(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = style_of(rt, this)?;
    let name = style_prop_name(rt);
    let v = opt_str(rt, arg(args, 0))?.unwrap_or_default();
    style_set(rt, id, &name, &v, false);
    Ok(Value::Undefined)
}

fn style_set_property(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = style_of(rt, this)?;
    let name = str_arg(rt, args, 0)?;
    let v = opt_str(rt, arg(args, 1))?.unwrap_or_default();
    let imp = opt_str(rt, arg(args, 2))?.is_some_and(|p| p.eq_ignore_ascii_case("important"));
    style_set(rt, id, &name, &v, imp);
    Ok(Value::Undefined)
}

fn style_get_property_value(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = style_of(rt, this)?;
    let name = style_decl::norm_name(&str_arg(rt, args, 0)?);
    let v = decls(id)
        .into_iter()
        .find(|d| d.0 == name)
        .map(|d| d.1)
        .unwrap_or_default();
    Ok(js_str(rt, &v))
}

fn style_get_priority(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = style_of(rt, this)?;
    let name = style_decl::norm_name(&str_arg(rt, args, 0)?);
    let imp = decls(id).into_iter().any(|d| d.0 == name && d.2);
    Ok(js_str(rt, if imp { "important" } else { "" }))
}

fn style_remove_property(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = style_of(rt, this)?;
    let name = style_decl::norm_name(&str_arg(rt, args, 0)?);
    let mut d = decls(id);
    let old = d
        .iter()
        .find(|x| x.0 == name)
        .map(|x| x.1.clone())
        .unwrap_or_default();
    d.retain(|x| x.0 != name);
    write_decls(rt, id, &d);
    Ok(js_str(rt, &old))
}

fn style_css_text(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = style_of(rt, this)?;
    let t = style_decl::serialize(&decls(id));
    Ok(js_str(rt, &t))
}

fn style_set_css_text(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = style_of(rt, this)?;
    let t = str_arg(rt, args, 0)?;
    let d = style_decl::parse(&t);
    write_decls(rt, id, &d);
    Ok(Value::Undefined)
}

fn style_length(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = style_of(rt, this)?;
    Ok(Value::Number(decls(id).len() as f64))
}

fn style_item(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = style_of(rt, this)?;
    let i = num_arg(rt, args, 0)?;
    let n = decls(id)
        .get(i.max(0.0) as usize)
        .map(|d| d.0.clone())
        .unwrap_or_default();
    Ok(js_str(rt, &n))
}

fn style_parent_rule(_: &mut Runtime, _: Value, _: &[Value]) -> R {
    Ok(Value::Null)
}

// -------------------------------------------- atributos refletidos

#[derive(Clone, Copy)]
enum Kind {
    /// Texto (ausente = padrão).
    Str(&'static str),
    /// URL resolvida contra o documento.
    Url,
    /// Booleano (presença).
    Bool,
    /// Inteiro (ausente/inválido = padrão).
    Long(i32),
}

/// (interface, propriedade, atributo, tipo).
const REFLECT: &[(&str, &str, &str, Kind)] = &[
    ("HTMLElement", "title", "title", Kind::Str("")),
    ("HTMLElement", "lang", "lang", Kind::Str("")),
    ("HTMLElement", "dir", "dir", Kind::Str("")),
    ("HTMLElement", "hidden", "hidden", Kind::Bool),
    ("HTMLElement", "accessKey", "accesskey", Kind::Str("")),
    ("HTMLElement", "nonce", "nonce", Kind::Str("")),
    ("HTMLElement", "autofocus", "autofocus", Kind::Bool),
    ("HTMLElement", "inert", "inert", Kind::Bool),
    ("HTMLElement", "inputMode", "inputmode", Kind::Str("")),
    ("HTMLElement", "enterKeyHint", "enterkeyhint", Kind::Str("")),
    ("HTMLElement", "popover", "popover", Kind::Str("")),
    ("HTMLElement", "translate", "translate", Kind::Str("")),
    ("HTMLElement", "draggable", "draggable", Kind::Bool),
    (
        "HTMLElement",
        "contentEditable",
        "contenteditable",
        Kind::Str("inherit"),
    ),
    ("Element", "slot", "slot", Kind::Str("")),
    ("Element", "role", "role", Kind::Str("")),
    ("HTMLAnchorElement", "href", "href", Kind::Url),
    ("HTMLAnchorElement", "target", "target", Kind::Str("")),
    ("HTMLAnchorElement", "download", "download", Kind::Str("")),
    ("HTMLAnchorElement", "rel", "rel", Kind::Str("")),
    ("HTMLAnchorElement", "hreflang", "hreflang", Kind::Str("")),
    ("HTMLAnchorElement", "type", "type", Kind::Str("")),
    (
        "HTMLAnchorElement",
        "referrerPolicy",
        "referrerpolicy",
        Kind::Str(""),
    ),
    ("HTMLAreaElement", "href", "href", Kind::Url),
    ("HTMLAreaElement", "alt", "alt", Kind::Str("")),
    ("HTMLAreaElement", "target", "target", Kind::Str("")),
    ("HTMLImageElement", "src", "src", Kind::Url),
    ("HTMLImageElement", "alt", "alt", Kind::Str("")),
    ("HTMLImageElement", "srcset", "srcset", Kind::Str("")),
    ("HTMLImageElement", "sizes", "sizes", Kind::Str("")),
    (
        "HTMLImageElement",
        "crossOrigin",
        "crossorigin",
        Kind::Str(""),
    ),
    ("HTMLImageElement", "useMap", "usemap", Kind::Str("")),
    ("HTMLImageElement", "isMap", "ismap", Kind::Bool),
    // Atributos obsoletos que o HTML ainda define (§ obsolete features).
    ("HTMLImageElement", "name", "name", Kind::Str("")),
    ("HTMLImageElement", "lowsrc", "lowsrc", Kind::Url),
    ("HTMLImageElement", "align", "align", Kind::Str("")),
    ("HTMLImageElement", "hspace", "hspace", Kind::Long(0)),
    ("HTMLImageElement", "vspace", "vspace", Kind::Long(0)),
    ("HTMLImageElement", "longDesc", "longdesc", Kind::Url),
    ("HTMLImageElement", "border", "border", Kind::Str("")),
    ("HTMLImageElement", "loading", "loading", Kind::Str("auto")),
    (
        "HTMLImageElement",
        "decoding",
        "decoding",
        Kind::Str("auto"),
    ),
    (
        "HTMLImageElement",
        "referrerPolicy",
        "referrerpolicy",
        Kind::Str(""),
    ),
    (
        "HTMLImageElement",
        "fetchPriority",
        "fetchpriority",
        Kind::Str("auto"),
    ),
    ("HTMLInputElement", "accept", "accept", Kind::Str("")),
    ("HTMLInputElement", "alt", "alt", Kind::Str("")),
    (
        "HTMLInputElement",
        "autocomplete",
        "autocomplete",
        Kind::Str(""),
    ),
    ("HTMLInputElement", "defaultChecked", "checked", Kind::Bool),
    ("HTMLInputElement", "defaultValue", "value", Kind::Str("")),
    ("HTMLInputElement", "disabled", "disabled", Kind::Bool),
    ("HTMLInputElement", "max", "max", Kind::Str("")),
    ("HTMLInputElement", "maxLength", "maxlength", Kind::Long(-1)),
    ("HTMLInputElement", "min", "min", Kind::Str("")),
    ("HTMLInputElement", "minLength", "minlength", Kind::Long(-1)),
    ("HTMLInputElement", "multiple", "multiple", Kind::Bool),
    ("HTMLInputElement", "name", "name", Kind::Str("")),
    ("HTMLInputElement", "pattern", "pattern", Kind::Str("")),
    (
        "HTMLInputElement",
        "placeholder",
        "placeholder",
        Kind::Str(""),
    ),
    ("HTMLInputElement", "readOnly", "readonly", Kind::Bool),
    ("HTMLInputElement", "required", "required", Kind::Bool),
    ("HTMLInputElement", "size", "size", Kind::Long(20)),
    ("HTMLInputElement", "src", "src", Kind::Url),
    ("HTMLInputElement", "step", "step", Kind::Str("")),
    ("HTMLInputElement", "formAction", "formaction", Kind::Url),
    ("HTMLButtonElement", "disabled", "disabled", Kind::Bool),
    ("HTMLButtonElement", "name", "name", Kind::Str("")),
    ("HTMLButtonElement", "value", "value", Kind::Str("")),
    ("HTMLButtonElement", "formAction", "formaction", Kind::Url),
    ("HTMLTextAreaElement", "name", "name", Kind::Str("")),
    (
        "HTMLTextAreaElement",
        "placeholder",
        "placeholder",
        Kind::Str(""),
    ),
    ("HTMLTextAreaElement", "rows", "rows", Kind::Long(2)),
    ("HTMLTextAreaElement", "cols", "cols", Kind::Long(20)),
    ("HTMLTextAreaElement", "disabled", "disabled", Kind::Bool),
    ("HTMLTextAreaElement", "readOnly", "readonly", Kind::Bool),
    ("HTMLTextAreaElement", "required", "required", Kind::Bool),
    (
        "HTMLTextAreaElement",
        "maxLength",
        "maxlength",
        Kind::Long(-1),
    ),
    (
        "HTMLTextAreaElement",
        "autocomplete",
        "autocomplete",
        Kind::Str(""),
    ),
    ("HTMLTextAreaElement", "wrap", "wrap", Kind::Str("")),
    ("HTMLSelectElement", "name", "name", Kind::Str("")),
    ("HTMLSelectElement", "disabled", "disabled", Kind::Bool),
    ("HTMLSelectElement", "multiple", "multiple", Kind::Bool),
    ("HTMLSelectElement", "required", "required", Kind::Bool),
    ("HTMLSelectElement", "size", "size", Kind::Long(0)),
    ("HTMLOptionElement", "disabled", "disabled", Kind::Bool),
    (
        "HTMLOptionElement",
        "defaultSelected",
        "selected",
        Kind::Bool,
    ),
    ("HTMLOptGroupElement", "disabled", "disabled", Kind::Bool),
    ("HTMLOptGroupElement", "label", "label", Kind::Str("")),
    ("HTMLFormElement", "action", "action", Kind::Url),
    ("HTMLFormElement", "method", "method", Kind::Str("get")),
    (
        "HTMLFormElement",
        "enctype",
        "enctype",
        Kind::Str("application/x-www-form-urlencoded"),
    ),
    ("HTMLFormElement", "target", "target", Kind::Str("")),
    ("HTMLFormElement", "name", "name", Kind::Str("")),
    ("HTMLFormElement", "noValidate", "novalidate", Kind::Bool),
    (
        "HTMLFormElement",
        "autocomplete",
        "autocomplete",
        Kind::Str("on"),
    ),
    ("HTMLLabelElement", "htmlFor", "for", Kind::Str("")),
    ("HTMLOutputElement", "htmlFor", "for", Kind::Str("")),
    ("HTMLLinkElement", "href", "href", Kind::Url),
    ("HTMLLinkElement", "rel", "rel", Kind::Str("")),
    ("HTMLLinkElement", "media", "media", Kind::Str("")),
    ("HTMLLinkElement", "type", "type", Kind::Str("")),
    ("HTMLLinkElement", "as", "as", Kind::Str("")),
    (
        "HTMLLinkElement",
        "crossOrigin",
        "crossorigin",
        Kind::Str(""),
    ),
    ("HTMLLinkElement", "integrity", "integrity", Kind::Str("")),
    ("HTMLLinkElement", "hreflang", "hreflang", Kind::Str("")),
    ("HTMLLinkElement", "disabled", "disabled", Kind::Bool),
    (
        "HTMLLinkElement",
        "fetchPriority",
        "fetchpriority",
        Kind::Str("auto"),
    ),
    (
        "HTMLLinkElement",
        "imageSrcset",
        "imagesrcset",
        Kind::Str(""),
    ),
    ("HTMLLinkElement", "imageSizes", "imagesizes", Kind::Str("")),
    ("HTMLScriptElement", "src", "src", Kind::Url),
    ("HTMLScriptElement", "type", "type", Kind::Str("")),
    ("HTMLScriptElement", "defer", "defer", Kind::Bool),
    ("HTMLScriptElement", "noModule", "nomodule", Kind::Bool),
    (
        "HTMLScriptElement",
        "crossOrigin",
        "crossorigin",
        Kind::Str(""),
    ),
    ("HTMLScriptElement", "integrity", "integrity", Kind::Str("")),
    ("HTMLScriptElement", "charset", "charset", Kind::Str("")),
    (
        "HTMLScriptElement",
        "referrerPolicy",
        "referrerpolicy",
        Kind::Str(""),
    ),
    (
        "HTMLScriptElement",
        "fetchPriority",
        "fetchpriority",
        Kind::Str("auto"),
    ),
    ("HTMLStyleElement", "media", "media", Kind::Str("")),
    ("HTMLStyleElement", "type", "type", Kind::Str("")),
    ("HTMLMetaElement", "name", "name", Kind::Str("")),
    ("HTMLMetaElement", "content", "content", Kind::Str("")),
    ("HTMLMetaElement", "httpEquiv", "http-equiv", Kind::Str("")),
    ("HTMLMetaElement", "charset", "charset", Kind::Str("")),
    ("HTMLIFrameElement", "src", "src", Kind::Url),
    ("HTMLIFrameElement", "name", "name", Kind::Str("")),
    ("HTMLIFrameElement", "width", "width", Kind::Str("")),
    ("HTMLIFrameElement", "height", "height", Kind::Str("")),
    ("HTMLIFrameElement", "allow", "allow", Kind::Str("")),
    (
        "HTMLIFrameElement",
        "allowFullscreen",
        "allowfullscreen",
        Kind::Bool,
    ),
    ("HTMLIFrameElement", "loading", "loading", Kind::Str("auto")),
    ("HTMLIFrameElement", "srcdoc", "srcdoc", Kind::Str("")),
    (
        "HTMLIFrameElement",
        "referrerPolicy",
        "referrerpolicy",
        Kind::Str(""),
    ),
    ("HTMLMediaElement", "src", "src", Kind::Url),
    ("HTMLMediaElement", "autoplay", "autoplay", Kind::Bool),
    ("HTMLMediaElement", "controls", "controls", Kind::Bool),
    ("HTMLMediaElement", "loop", "loop", Kind::Bool),
    ("HTMLMediaElement", "defaultMuted", "muted", Kind::Bool),
    ("HTMLMediaElement", "preload", "preload", Kind::Str("auto")),
    (
        "HTMLMediaElement",
        "crossOrigin",
        "crossorigin",
        Kind::Str(""),
    ),
    ("HTMLVideoElement", "poster", "poster", Kind::Url),
    ("HTMLVideoElement", "playsInline", "playsinline", Kind::Bool),
    ("HTMLVideoElement", "width", "width", Kind::Long(0)),
    ("HTMLVideoElement", "height", "height", Kind::Long(0)),
    ("HTMLSourceElement", "src", "src", Kind::Url),
    ("HTMLSourceElement", "srcset", "srcset", Kind::Str("")),
    ("HTMLSourceElement", "sizes", "sizes", Kind::Str("")),
    ("HTMLSourceElement", "media", "media", Kind::Str("")),
    ("HTMLSourceElement", "type", "type", Kind::Str("")),
    ("HTMLTableCellElement", "colSpan", "colspan", Kind::Long(1)),
    ("HTMLTableCellElement", "rowSpan", "rowspan", Kind::Long(1)),
    ("HTMLTableCellElement", "headers", "headers", Kind::Str("")),
    ("HTMLTableCellElement", "scope", "scope", Kind::Str("")),
    ("HTMLOListElement", "start", "start", Kind::Long(1)),
    ("HTMLOListElement", "reversed", "reversed", Kind::Bool),
    ("HTMLOListElement", "type", "type", Kind::Str("")),
    ("HTMLLIElement", "value", "value", Kind::Long(0)),
    ("HTMLDetailsElement", "open", "open", Kind::Bool),
    ("HTMLSlotElement", "name", "name", Kind::Str("")),
    ("HTMLDialogElement", "open", "open", Kind::Bool),
    ("HTMLCanvasElement", "width", "width", Kind::Long(300)),
    ("HTMLCanvasElement", "height", "height", Kind::Long(150)),
    ("HTMLBaseElement", "href", "href", Kind::Url),
    ("HTMLBaseElement", "target", "target", Kind::Str("")),
    ("HTMLTimeElement", "dateTime", "datetime", Kind::Str("")),
    ("HTMLDataElement", "value", "value", Kind::Str("")),
    ("HTMLQuoteElement", "cite", "cite", Kind::Url),
    ("HTMLModElement", "cite", "cite", Kind::Url),
    ("HTMLEmbedElement", "src", "src", Kind::Url),
    ("HTMLEmbedElement", "type", "type", Kind::Str("")),
    ("HTMLObjectElement", "data", "data", Kind::Url),
    ("HTMLObjectElement", "type", "type", Kind::Str("")),
    ("HTMLTrackElement", "src", "src", Kind::Url),
    ("HTMLTrackElement", "kind", "kind", Kind::Str("subtitles")),
    ("HTMLTrackElement", "label", "label", Kind::Str("")),
    ("HTMLProgressElement", "max", "max", Kind::Str("1")),
    ("HTMLMeterElement", "min", "min", Kind::Str("0")),
    ("HTMLMeterElement", "max", "max", Kind::Str("1")),
    ("HTMLFieldSetElement", "disabled", "disabled", Kind::Bool),
    ("HTMLFieldSetElement", "name", "name", Kind::Str("")),
];

fn reflect_entry(rt: &Runtime) -> Option<(&'static str, Kind)> {
    let i = rt.callee_data().as_number()?;
    REFLECT.get(i as usize).map(|e| (e.2, e.3))
}

fn reflect_get(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let Some((attr, kind)) = reflect_entry(rt) else {
        return Ok(Value::Undefined);
    };
    let (v, base) = with(|s| {
        (
            s.doc
                .element(id)
                .and_then(|e| e.attr(attr))
                .map(str::to_string),
            s.url.clone(),
        )
    });
    Ok(match kind {
        Kind::Bool => Value::Bool(v.is_some()),
        Kind::Str(d) => js_str(rt, v.as_deref().unwrap_or(d)),
        Kind::Long(d) => {
            Value::Number(v.and_then(|x| x.trim().parse::<i32>().ok()).unwrap_or(d) as f64)
        }
        Kind::Url => match v {
            Some(x) => {
                let r = base.join(&x).map_or(x, |u| u.href());
                js_str(rt, &r)
            }
            None => js_str(rt, ""),
        },
    })
}

fn reflect_set(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let Some((attr, kind)) = reflect_entry(rt) else {
        return Ok(Value::Undefined);
    };
    match kind {
        Kind::Bool => {
            if rt_bool(rt, arg(args, 0)) {
                set_attr(rt, id, attr, "");
            } else {
                remove_attr(rt, id, attr);
            }
        }
        Kind::Long(_) => {
            let n = num_arg(rt, args, 0)?;
            let n = if n.is_finite() { n.trunc() as i64 } else { 0 };
            set_attr(rt, id, attr, &n.to_string());
        }
        _ => {
            let v = str_arg(rt, args, 0)?;
            set_attr(rt, id, attr, &v);
        }
    }
    Ok(Value::Undefined)
}

// ------------------------------------- propriedades especiais de forms

fn form_tag(rt: &mut Runtime, this: Value) -> Result<(NodeId, String), Value> {
    let id = this_node(rt, this)?;
    let t = with(|s| s.doc.tag(id).unwrap_or("").to_string());
    Ok((id, t))
}

pub(crate) fn input_type(s: &State, id: NodeId) -> String {
    let t = s
        .doc
        .element(id)
        .and_then(|e| e.attr("type"))
        .unwrap_or("")
        .to_ascii_lowercase();
    const KNOWN: &[&str] = &[
        "text",
        "password",
        "checkbox",
        "radio",
        "submit",
        "reset",
        "button",
        "hidden",
        "email",
        "number",
        "search",
        "tel",
        "url",
        "date",
        "time",
        "datetime-local",
        "month",
        "week",
        "color",
        "range",
        "file",
        "image",
    ];
    if KNOWN.contains(&t.as_str()) {
        t
    } else {
        "text".into()
    }
}

fn get_type(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let (id, tag) = form_tag(rt, this)?;
    let t = with(|s| match tag.as_str() {
        "input" => input_type(s, id),
        "button" => {
            let t = s
                .doc
                .element(id)
                .and_then(|e| e.attr("type"))
                .unwrap_or("submit")
                .to_ascii_lowercase();
            if matches!(t.as_str(), "submit" | "reset" | "button") {
                t
            } else {
                "submit".into()
            }
        }
        "select" => {
            if s.doc
                .element(id)
                .is_some_and(|e| e.attr("multiple").is_some())
            {
                "select-multiple".into()
            } else {
                "select-one".into()
            }
        }
        "textarea" => "textarea".into(),
        _ => s
            .doc
            .element(id)
            .and_then(|e| e.attr("type"))
            .unwrap_or("")
            .to_string(),
    });
    Ok(js_str(rt, &t))
}

fn set_type(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let v = str_arg(rt, args, 0)?;
    set_attr(rt, id, "type", &v);
    Ok(Value::Undefined)
}

/// Opções de um `<select>` (inclusive dentro de `<optgroup>`).
pub(crate) fn options_of(s: &State, id: NodeId) -> Vec<NodeId> {
    s.doc
        .descendants(id)
        .filter(|&d| s.doc.is_tag(d, "option"))
        .collect()
}

pub(crate) fn option_value(s: &State, id: NodeId) -> String {
    match s.doc.element(id).and_then(|e| e.attr("value")) {
        Some(v) => v.to_string(),
        None => s
            .doc
            .text_content(id)
            .split_ascii_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
    }
}

fn selected_index(s: &State, id: NodeId) -> i32 {
    let opts = options_of(s, id);
    if let Some(i) = opts.iter().position(|&o| {
        s.doc
            .element(o)
            .is_some_and(|e| e.attr("selected").is_some())
    }) {
        return i as i32;
    }
    let multiple = s
        .doc
        .element(id)
        .is_some_and(|e| e.attr("multiple").is_some());
    if opts.is_empty() || multiple {
        -1
    } else {
        0
    }
}

fn get_value(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let (id, tag) = form_tag(rt, this)?;
    let v = with(|s| match tag.as_str() {
        "textarea" => s
            .doc
            .element(id)
            .and_then(|e| e.attr("value"))
            .map(str::to_string)
            .unwrap_or_else(|| s.doc.text_content(id)),
        "select" => {
            let i = selected_index(s, id);
            options_of(s, id)
                .get(i.max(0) as usize)
                .filter(|_| i >= 0)
                .map(|&o| option_value(s, o))
                .unwrap_or_default()
        }
        "option" => option_value(s, id),
        "input" => {
            if input_type(s, id) == "file" {
                s.input_files
                    .get(&id)
                    .and_then(|fs| fs.first())
                    .map(|f| format!("C:\\fakepath\\{}", f.name))
                    .unwrap_or_default()
            } else {
                let v = s
                    .doc
                    .element(id)
                    .and_then(|e| e.attr("value"))
                    .map(str::to_string);
                match v {
                    Some(v) => v,
                    None if matches!(input_type(s, id).as_str(), "checkbox" | "radio") => {
                        "on".into()
                    }
                    None => String::new(),
                }
            }
        }
        _ => s
            .doc
            .element(id)
            .and_then(|e| e.attr("value"))
            .unwrap_or("")
            .to_string(),
    });
    Ok(js_str(rt, &v))
}

fn set_value(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let (id, tag) = form_tag(rt, this)?;
    let v = opt_str(rt, arg(args, 0))?.unwrap_or_default();
    if tag == "select" {
        let opts = with(|s| {
            options_of(s, id)
                .into_iter()
                .map(|o| (o, option_value(s, o) == v))
                .collect::<Vec<_>>()
        });
        let mut done = false;
        for (o, m) in opts {
            if m && !done {
                set_attr(rt, o, "selected", "");
                done = true;
            } else {
                remove_attr(rt, o, "selected");
            }
        }
        return Ok(Value::Undefined);
    }
    if tag == "input" && with(|s| input_type(s, id) == "file") {
        if v.is_empty() {
            with(|s| {
                s.input_files.remove(&id);
            });
            remove_attr(rt, id, "value");
        }
        return Ok(Value::Undefined);
    }
    // O valor aparece na tela pelo atributo (o layout lê `value`).
    set_attr(rt, id, "value", &v);
    Ok(Value::Undefined)
}

fn get_files(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let files = with(|s| {
        if !s.doc.is_tag(id, "input") || input_type(s, id) != "file" {
            return None;
        }
        Some(s.input_files.get(&id).cloned().unwrap_or_default())
    });
    let Some(files) = files else {
        return Ok(Value::Null);
    };
    let mut items = Vec::with_capacity(files.len());
    for f in files {
        let name = rt.new_string(&f.name);
        let mime = rt.new_string(&f.mime);
        let byte_vals: Vec<Value> = f
            .bytes
            .into_iter()
            .map(|b| Value::Number(b as f64))
            .collect();
        let bytes_arr = rt.new_array(&byte_vals);
        let lm = Value::Number(f.last_modified as f64);
        items.push(rt.new_array(&[name, mime, bytes_arr, lm]));
    }
    let items_arr = rt.new_array(&items);
    let g = rt.global();
    if let Ok(Value::Object(maker)) = rt.get(g, "__rush_make_file_list") {
        return rt
            .call(Value::Object(maker), g, &[items_arr])
            .map_err(|e| e.value);
    }
    Ok(Value::Null)
}

pub(crate) fn pick_file(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let node = node_arg(rt, args, 0)?;
    with(|s| s.queue_file_pick(node));
    Ok(Value::Undefined)
}

fn get_checked(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    Ok(Value::Bool(with(|s| {
        s.doc
            .element(id)
            .is_some_and(|e| e.attr("checked").is_some())
    })))
}

fn set_checked(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    if rt_bool(rt, arg(args, 0)) {
        // Rádios do mesmo grupo se desmarcam.
        let others: Vec<NodeId> = with(|s| {
            let e = s.doc.element(id);
            let is_radio = input_type(s, id) == "radio";
            let name = e.and_then(|e| e.attr("name")).map(str::to_string);
            match (is_radio, name) {
                (true, Some(n)) => s
                    .doc
                    .descendants(NodeId::ROOT)
                    .filter(|&d| {
                        d != id
                            && s.doc.is_tag(d, "input")
                            && s.doc.element(d).and_then(|e| e.attr("name")) == Some(n.as_str())
                    })
                    .collect(),
                _ => Vec::new(),
            }
        });
        for o in others {
            remove_attr(rt, o, "checked");
        }
        set_attr(rt, id, "checked", "");
    } else {
        remove_attr(rt, id, "checked");
    }
    Ok(Value::Undefined)
}

fn get_selected(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let sel = with(|s| {
        let select = s.doc.parent(id).and_then(|p| {
            if s.doc.is_tag(p, "select") {
                Some(p)
            } else {
                s.doc.parent(p).filter(|&g| s.doc.is_tag(g, "select"))
            }
        });
        match select {
            Some(sel) => {
                let i = selected_index(s, sel);
                i >= 0 && options_of(s, sel).get(i as usize) == Some(&id)
            }
            None => s
                .doc
                .element(id)
                .is_some_and(|e| e.attr("selected").is_some()),
        }
    });
    Ok(Value::Bool(sel))
}

fn set_selected(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    if rt_bool(rt, arg(args, 0)) {
        let siblings: Vec<NodeId> = with(|s| {
            let mut cur = s.doc.parent(id);
            while let Some(c) = cur {
                if s.doc.is_tag(c, "select") {
                    if s.doc
                        .element(c)
                        .is_some_and(|e| e.attr("multiple").is_some())
                    {
                        return Vec::new();
                    }
                    return options_of(s, c).into_iter().filter(|&o| o != id).collect();
                }
                cur = s.doc.parent(c);
            }
            Vec::new()
        });
        for o in siblings {
            remove_attr(rt, o, "selected");
        }
        set_attr(rt, id, "selected", "");
    } else {
        remove_attr(rt, id, "selected");
    }
    Ok(Value::Undefined)
}

fn get_selected_index(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    Ok(Value::Number(with(|s| selected_index(s, id)) as f64))
}

fn set_selected_index(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let i = num_arg(rt, args, 0)?;
    let opts = with(|s| options_of(s, id));
    for (k, o) in opts.into_iter().enumerate() {
        if k as f64 == i {
            set_attr(rt, o, "selected", "");
        } else {
            remove_attr(rt, o, "selected");
        }
    }
    Ok(Value::Undefined)
}

fn get_options(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let o = with(|s| options_of(s, id));
    Ok(node_list(rt, &o))
}

fn get_option_text(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let t = with(|s| {
        s.doc
            .text_content(id)
            .split_ascii_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    });
    Ok(js_str(rt, &t))
}

fn get_option_label(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let l = with(|s| {
        s.doc
            .element(id)
            .and_then(|e| e.attr("label"))
            .map(str::to_string)
    });
    match l {
        Some(l) => Ok(js_str(rt, &l)),
        None => get_option_text(rt, this, &[]),
    }
}

pub(crate) fn form_of_control(s: &State, id: NodeId) -> Option<NodeId> {
    if let Some(fid) = s.doc.element(id).and_then(|e| e.attr("form")) {
        if !fid.is_empty() {
            if let Some(f) = s.doc.descendants(NodeId::ROOT).find(|&d| {
                s.doc.is_tag(d, "form") && s.doc.element(d).and_then(|e| e.id()) == Some(fid)
            }) {
                return Some(f);
            }
        }
    }
    let mut cur = s.doc.parent(id);
    while let Some(c) = cur {
        if s.doc.is_tag(c, "form") {
            return Some(c);
        }
        cur = s.doc.parent(c);
    }
    None
}

fn form_encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b' ' => out.push('+'),
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'*' => {
                out.push(b as char);
            }
            _ => {
                out.push('%');
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0xF) as usize] as char);
            }
        }
    }
    out
}

pub(crate) fn submit_form(
    rt: &mut Runtime,
    form_id: NodeId,
    submitter: Option<NodeId>,
    fire_event: bool,
) {
    crate::autofill::submitting(form_id);
    if fire_event && !fire_cancelable(rt, Target::Node(form_id), "submit", true, true) {
        return;
    }
    let nav = with(|s| {
        let form_el = s.doc.element(form_id)?;
        let raw_action = submitter
            .and_then(|sub| s.doc.element(sub)?.attr("formaction"))
            .or_else(|| form_el.attr("action"))
            .unwrap_or("");
        let cur_href = s.url.href();
        let mut target_url = if raw_action.is_empty() {
            cur_href.split('#').next().unwrap_or(&cur_href).to_string()
        } else {
            crate::url::resolve(&cur_href, raw_action).unwrap_or_else(|| cur_href.clone())
        };
        let method = submitter
            .and_then(|sub| s.doc.element(sub)?.attr("formmethod"))
            .or_else(|| form_el.attr("method"))
            .unwrap_or("get")
            .to_ascii_lowercase();
        let enctype = submitter
            .and_then(|sub| s.doc.element(sub)?.attr("formenctype"))
            .or_else(|| form_el.attr("enctype"))
            .unwrap_or("application/x-www-form-urlencoded")
            .to_ascii_lowercase();

        let mut pairs: Vec<(String, String)> = Vec::new();
        let mut file_parts: Vec<(String, crate::state::PickedFileData)> = Vec::new();
        for d in s.doc.descendants(NodeId::ROOT) {
            if form_of_control(s, d) != Some(form_id) {
                continue;
            }
            let Some(el) = s.doc.element(d) else {
                continue;
            };
            if el.attr("disabled").is_some() {
                continue;
            }
            let Some(name) = el.attr("name").filter(|n| !n.is_empty()) else {
                continue;
            };
            match &*el.tag {
                "input" => {
                    let ty = input_type(s, d);
                    match ty.as_str() {
                        "checkbox" | "radio" => {
                            if el.attr("checked").is_none() {
                                continue;
                            }
                            let val = el.attr("value").unwrap_or("on").to_string();
                            pairs.push((name.to_string(), val));
                        }
                        "submit" | "button" | "reset" | "image" => {
                            if submitter != Some(d) {
                                continue;
                            }
                            let val = el.attr("value").unwrap_or("").to_string();
                            pairs.push((name.to_string(), val));
                        }
                        "file" => {
                            if let Some(files) = s.input_files.get(&d) {
                                for f in files {
                                    file_parts.push((name.to_string(), f.clone()));
                                }
                            }
                        }
                        _ => {
                            let val = el.attr("value").unwrap_or("").to_string();
                            pairs.push((name.to_string(), val));
                        }
                    }
                }
                "button" => {
                    if submitter != Some(d) {
                        continue;
                    }
                    let val = el.attr("value").unwrap_or("").to_string();
                    pairs.push((name.to_string(), val));
                }
                "textarea" => {
                    let val = editable_text(s, d);
                    pairs.push((name.to_string(), val));
                }
                "select" => {
                    let opts = options_of(s, d);
                    if el.attr("multiple").is_some() {
                        for o in opts {
                            if s.doc
                                .element(o)
                                .is_some_and(|oe| oe.attr("selected").is_some())
                            {
                                pairs.push((name.to_string(), option_value(s, o)));
                            }
                        }
                    } else {
                        let i = selected_index(s, d);
                        if i >= 0 {
                            if let Some(&o) = opts.get(i as usize) {
                                pairs.push((name.to_string(), option_value(s, o)));
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        if method == "post" {
            if enctype == "multipart/form-data" {
                let boundary = "----RushFormBoundary7e8b9c";
                let mut body = Vec::new();
                for (k, v) in &pairs {
                    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
                    body.extend_from_slice(
                        format!(
                            "Content-Disposition: form-data; name=\"{}\"\r\n\r\n{}\r\n",
                            k.replace('"', "\\\""),
                            v
                        )
                        .as_bytes(),
                    );
                }
                for (k, f) in &file_parts {
                    let mime = if f.mime.is_empty() {
                        "application/octet-stream"
                    } else {
                        &f.mime
                    };
                    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
                    body.extend_from_slice(
                        format!(
                            "Content-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\nContent-Type: {mime}\r\n\r\n",
                            k.replace('"', "\\\""),
                            f.name.replace('"', "\\\""),
                        )
                        .as_bytes(),
                    );
                    body.extend_from_slice(&f.bytes);
                    body.extend_from_slice(b"\r\n");
                }
                body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
                Some(crate::state::NavRequest::Post {
                    url: target_url,
                    content_type: format!("multipart/form-data; boundary={boundary}"),
                    body,
                })
            } else {
                let encoded = pairs
                    .iter()
                    .map(|(k, v)| {
                        format!("{}={}", form_encode_component(k), form_encode_component(v))
                    })
                    .collect::<Vec<_>>()
                    .join("&");
                Some(crate::state::NavRequest::Post {
                    url: target_url,
                    content_type: "application/x-www-form-urlencoded".into(),
                    body: encoded.into_bytes(),
                })
            }
        } else {
            let encoded = pairs
                .iter()
                .map(|(k, v)| format!("{}={}", form_encode_component(k), form_encode_component(v)))
                .collect::<Vec<_>>()
                .join("&");
            let base = target_url.split('#').next().unwrap_or(&target_url);
            let base_no_q = base.split('?').next().unwrap_or(base);
            target_url = if encoded.is_empty() {
                base_no_q.to_string()
            } else {
                format!("{base_no_q}?{encoded}")
            };
            Some(crate::state::NavRequest::Load {
                url: target_url,
                replace: false,
            })
        }
    });
    if let Some(req) = nav {
        with(|s| s.nav_requests.push(req));
    }
}

fn form_submit(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    submit_form(rt, id, None, false);
    Ok(Value::Undefined)
}

fn form_request_submit(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let sub = node_of(rt, arg(args, 0));
    submit_form(rt, id, sub, true);
    Ok(Value::Undefined)
}

fn form_reset(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    if !fire(rt, Target::Node(id), "reset", true) {
        return Ok(Value::Undefined);
    }
    let nodes: Vec<NodeId> = with(|s| {
        s.doc
            .descendants(NodeId::ROOT)
            .filter(|&d| form_of_control(s, d) == Some(id))
            .collect()
    });
    for n in nodes {
        let tag = with(|s| s.doc.tag(n).map(str::to_string));
        if tag.as_deref() == Some("textarea") {
            let def = with(|s| s.doc.text_content(n));
            set_attr(rt, n, "value", &def);
        }
    }
    Ok(Value::Undefined)
}

fn get_form(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let f = with(|s| form_of_control(s, id));
    Ok(wrap_opt(rt, f))
}

fn get_form_elements(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let r: Vec<NodeId> = with(|s| {
        s.doc
            .descendants(id)
            .filter(|&d| {
                matches!(
                    s.doc.tag(d),
                    Some(
                        "input"
                            | "button"
                            | "select"
                            | "textarea"
                            | "fieldset"
                            | "output"
                            | "object"
                    )
                )
            })
            .collect()
    });
    Ok(node_list(rt, &r))
}

fn get_labels(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let r: Vec<NodeId> = with(|s| {
        let my_id = s.doc.element(id).and_then(|e| e.id()).map(str::to_string);
        s.doc
            .descendants(NodeId::ROOT)
            .filter(|&d| {
                s.doc.is_tag(d, "label")
                    && (s.doc.contains(d, id)
                        || (my_id.is_some()
                            && s.doc.element(d).and_then(|e| e.attr("for")) == my_id.as_deref()))
            })
            .collect()
    });
    Ok(node_list(rt, &r))
}

fn get_complete(_: &mut Runtime, _: Value, _: &[Value]) -> R {
    Ok(Value::Bool(true))
}

fn img_natural(rt: &mut Runtime, this: Value, attr: &str) -> R {
    let id = this_node(rt, this)?;
    let n = with(|s| {
        let has_attr = s.doc.element(id).is_some_and(|e| e.attr(attr).is_some());
        if !has_attr {
            if let Some((w, h)) = crate::webgl::natural_size(s, id) {
                return if attr == "width" { w as f64 } else { h as f64 };
            }
        }
        s.doc
            .element(id)
            .and_then(|e| e.attr(attr))
            .and_then(|v| v.trim().trim_end_matches("px").parse::<f64>().ok())
            .unwrap_or(0.0)
    });
    Ok(Value::Number(n))
}

fn video_dimension(rt: &mut Runtime, this: Value, name: &str) -> R {
    let id = this_node(rt, this)?;
    let n = with(|s| {
        // Dimensão real dos quadros (faixa de vídeo conhecida); sem ela,
        // 0 — como no Chrome antes de `loadedmetadata`.
        s.media
            .get(&id)
            .and_then(|st| st.video_size)
            .map_or(0, |(w, h)| if name == "width" { w } else { h })
    });
    Ok(Value::Number(n as f64))
}

fn media_seeking(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    Ok(Value::Bool(with(|s| {
        s.media.get(&id).is_some_and(|st| st.seeking)
    })))
}

fn get_video_width(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    video_dimension(rt, this, "width")
}

fn get_video_height(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    video_dimension(rt, this, "height")
}

fn get_natural_width(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    img_natural(rt, this, "width")
}

fn get_natural_height(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    img_natural(rt, this, "height")
}

fn get_img_width(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    if let Some(b) = crate::geom::rect_of(rt, id) {
        return Ok(Value::Number(b.w.round() as f64));
    }
    img_natural(rt, this, "width")
}

fn get_img_height(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    if let Some(b) = crate::geom::rect_of(rt, id) {
        return Ok(Value::Number(b.h.round() as f64));
    }
    img_natural(rt, this, "height")
}

fn set_img_width(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let n = num_arg(rt, args, 0)?;
    set_attr(rt, id, "width", &(n.max(0.0) as u32).to_string());
    Ok(Value::Undefined)
}

fn set_img_height(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let n = num_arg(rt, args, 0)?;
    set_attr(rt, id, "height", &(n.max(0.0) as u32).to_string());
    Ok(Value::Undefined)
}

fn get_current_src(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let (src, base) = with(|s| {
        (
            s.doc
                .element(id)
                .and_then(rush_layout::img_key)
                .map(str::to_string),
            s.url.clone(),
        )
    });
    let r = src
        .map(|x| base.join(&x).map_or(x, |u| u.href()))
        .unwrap_or_default();
    Ok(js_str(rt, &r))
}

/// `script.text` e `textContent` de forma equivalente.
fn get_script_text(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    get_text_content(rt, this, &[])
}

fn get_script_async(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    Ok(Value::Bool(with(|s| {
        s.doc.element(id).is_some_and(|e| e.attr("async").is_some())
            || !s.started_scripts.contains(&id) && !s.doc.is_connected(id)
    })))
}

fn set_script_async(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    if rt_bool(rt, arg(args, 0)) {
        set_attr(rt, id, "async", "");
    } else {
        remove_attr(rt, id, "async");
    }
    Ok(Value::Undefined)
}

/// Decomposição de URL de `<a>`/`<area>` (`a.pathname`, `a.host`...).
fn anchor_part(rt: &mut Runtime, this: Value, part: &str) -> R {
    let id = this_node(rt, this)?;
    let (href, base) = with(|s| {
        (
            s.doc
                .element(id)
                .and_then(|e| e.attr("href"))
                .map(str::to_string),
            s.url.clone(),
        )
    });
    let v = href
        .and_then(|h| base.join(&h))
        .map(|u| u.get(part))
        .unwrap_or_default();
    Ok(js_str(rt, &v))
}

macro_rules! anchor_getters {
    ($($f:ident => $p:literal),*) => {
        $(fn $f(rt: &mut Runtime, this: Value, _: &[Value]) -> R { anchor_part(rt, this, $p) })*
        const ANCHOR_PARTS: &[(&str, rush_js::NativeFn)] = &[$(($p, $f)),*];
    };
}

anchor_getters!(
    a_protocol => "protocol", a_host => "host", a_hostname => "hostname", a_port => "port",
    a_pathname => "pathname", a_search => "search", a_hash => "hash", a_origin => "origin",
    a_username => "username", a_password => "password"
);

fn get_inner_text(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let t = with(|s| crate::geom::inner_text(s, id));
    Ok(js_str(rt, &t))
}

fn get_tab_index(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let n = with(|s| {
        let e = s.doc.element(id)?;
        if let Some(v) = e
            .attr("tabindex")
            .and_then(|v| v.trim().parse::<i32>().ok())
        {
            return Some(v);
        }
        Some(
            if matches!(
                &*e.tag,
                "a" | "button" | "input" | "select" | "textarea" | "iframe"
            ) || (&*e.tag == "a" && e.attr("href").is_some())
            {
                0
            } else {
                -1
            },
        )
    });
    Ok(Value::Number(n.unwrap_or(-1) as f64))
}

fn set_tab_index(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let n = num_arg(rt, args, 0)?;
    set_attr(rt, id, "tabindex", &(n as i64).to_string());
    Ok(Value::Undefined)
}

fn get_is_content_editable(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    Ok(Value::Bool(with(|s| {
        let mut cur = Some(id);
        while let Some(c) = cur {
            if let Some(v) = s.doc.element(c).and_then(|e| e.attr("contenteditable")) {
                return v != "false";
            }
            cur = s.doc.parent(c);
        }
        false
    })))
}

fn select_all_fn(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    with(|s| {
        let len = editable_text(s, id).chars().count();
        s.carets.insert(id, (0, len));
        s.doc.touch();
    });
    Ok(Value::Undefined)
}

fn set_selection_range_fn(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let start = num_arg(rt, args, 0)?.max(0.0) as usize;
    let end = num_arg(rt, args, 1)?.max(0.0) as usize;
    with(|s| {
        let len = editable_text(s, id).chars().count();
        s.carets.insert(id, (start.min(len), end.min(len)));
        s.doc.touch();
    });
    Ok(Value::Undefined)
}

fn get_selection_start(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let pos = with(|s| {
        let len = editable_text(s, id).chars().count();
        s.carets
            .get(&id)
            .map_or(len, |(a, b)| (*a).min(*b).min(len))
    });
    Ok(Value::Number(pos as f64))
}

fn set_selection_start(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let start = num_arg(rt, args, 0)?.max(0.0) as usize;
    with(|s| {
        let len = editable_text(s, id).chars().count();
        let (_, b) = s.carets.get(&id).copied().unwrap_or((len, len));
        let s_clamped = start.min(len);
        s.carets.insert(id, (s_clamped, b.max(s_clamped).min(len)));
        s.doc.touch();
    });
    Ok(Value::Undefined)
}

fn get_selection_end(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let pos = with(|s| {
        let len = editable_text(s, id).chars().count();
        s.carets
            .get(&id)
            .map_or(len, |(a, b)| (*a).max(*b).min(len))
    });
    Ok(Value::Number(pos as f64))
}

fn set_selection_end(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let end = num_arg(rt, args, 0)?.max(0.0) as usize;
    with(|s| {
        let len = editable_text(s, id).chars().count();
        let (a, _) = s.carets.get(&id).copied().unwrap_or((len, len));
        let e_clamped = end.min(len);
        s.carets.insert(id, (a.min(e_clamped), e_clamped));
        s.doc.touch();
    });
    Ok(Value::Undefined)
}

fn ret_true(_: &mut Runtime, _: Value, _: &[Value]) -> R {
    Ok(Value::Bool(true))
}

fn ret_empty_string(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    Ok(js_str(rt, ""))
}

// --------------------------------------------------------- instalação

type Getter = rush_js::NativeFn;

fn acc(rt: &mut Runtime, p: Value, name: &str, get: Getter, set: Option<Getter>) {
    E::define_accessor(rt, p, name, Some(get), set);
}

fn method(rt: &mut Runtime, p: Value, name: &str, f: Getter, len: u32) {
    rt.define_function(p, name, f, len);
}

/// Instala as nativas nos protótipos. `protos` segue `wrap::all_ifaces()`.
pub(crate) fn install(rt: &mut Runtime, protos: &[Value], by_name: &dyn Fn(&str) -> Value) {
    use crate::wrap::*;
    let node = protos[I_NODE];
    let element = protos[I_ELEMENT];
    let html = protos[I_HTML_ELEMENT];
    let svg = protos[I_SVG_ELEMENT];
    let document = protos[I_DOCUMENT];
    let fragment = protos[I_FRAGMENT];
    let chardata = protos[I_CHARACTER_DATA];
    let text = protos[I_TEXT];
    let doctype = protos[I_DOCTYPE];

    // Constantes de Node (no protótipo; o construtor recebe no lib.rs).
    for (n, v) in NODE_CONSTANTS {
        E::define_const(rt, node, n, Value::Number(*v as f64));
    }

    acc(rt, node, "nodeType", get_node_type, None);
    acc(rt, node, "nodeName", get_node_name, None);
    acc(rt, node, "nodeValue", get_node_value, Some(set_node_value));
    acc(
        rt,
        node,
        "textContent",
        get_text_content,
        Some(set_text_content_fn),
    );
    acc(rt, node, "parentNode", get_parent_node, None);
    acc(rt, node, "parentElement", get_parent_element, None);
    acc(rt, node, "childNodes", get_child_nodes, None);
    acc(rt, node, "firstChild", get_first_child, None);
    acc(rt, node, "lastChild", get_last_child, None);
    acc(rt, node, "nextSibling", get_next_sibling, None);
    acc(rt, node, "previousSibling", get_prev_sibling, None);
    acc(rt, node, "ownerDocument", get_owner_document, None);
    acc(rt, node, "isConnected", get_is_connected, None);
    acc(rt, node, "baseURI", get_base_uri, None);
    method(rt, node, "appendChild", append_child, 1);
    method(rt, node, "insertBefore", insert_before, 2);
    method(rt, node, "removeChild", remove_child, 1);
    method(rt, node, "replaceChild", replace_child, 2);
    method(rt, node, "cloneNode", clone_node, 0);
    method(rt, node, "contains", contains, 1);
    method(rt, node, "hasChildNodes", has_child_nodes, 0);
    method(rt, node, "getRootNode", get_root_node, 0);
    method(rt, node, "isSameNode", is_same_node, 1);
    method(rt, node, "isEqualNode", is_equal_node, 1);
    method(
        rt,
        node,
        "compareDocumentPosition",
        compare_document_position,
        1,
    );
    method(rt, node, "normalize", normalize, 0);
    method(rt, node, "lookupNamespaceURI", ret_null, 1);
    method(rt, node, "isDefaultNamespace", ret_false, 1);

    // ParentNode: Element, Document, DocumentFragment.
    for p in [element, document, fragment] {
        acc(rt, p, "children", get_children, None);
        acc(rt, p, "firstElementChild", get_first_element_child, None);
        acc(rt, p, "lastElementChild", get_last_element_child, None);
        acc(rt, p, "childElementCount", get_child_element_count, None);
        method(rt, p, "append", append, 1);
        method(rt, p, "prepend", prepend, 1);
        method(rt, p, "replaceChildren", replace_children_fn, 0);
        method(rt, p, "querySelector", query_selector, 1);
        method(rt, p, "querySelectorAll", query_selector_all, 1);
    }
    for p in [element, document] {
        method(rt, p, "getElementsByTagName", get_by_tag, 1);
        method(rt, p, "getElementsByTagNameNS", get_by_tag_ns, 2);
        method(rt, p, "getElementsByClassName", get_by_class, 1);
    }
    method(rt, fragment, "getElementById", get_element_by_id, 1);
    // ChildNode: Element, CharacterData, DocumentType.
    for p in [element, chardata, doctype] {
        method(rt, p, "before", before, 0);
        method(rt, p, "after", after, 0);
        method(rt, p, "replaceWith", replace_with, 0);
        method(rt, p, "remove", remove_self, 0);
    }
    for p in [element, chardata] {
        acc(rt, p, "nextElementSibling", get_next_element_sibling, None);
        acc(
            rt,
            p,
            "previousElementSibling",
            get_prev_element_sibling,
            None,
        );
    }

    // Element.
    acc(rt, element, "tagName", el_tag_name, None);
    acc(rt, element, "localName", el_local_name, None);
    acc(rt, element, "namespaceURI", el_namespace, None);
    acc(rt, element, "prefix", ret_null, None);
    acc(rt, element, "id", get_id, Some(set_id));
    acc(
        rt,
        element,
        "className",
        get_class_name,
        Some(set_class_name),
    );
    acc(rt, element, "classList", get_class_list, None);
    acc(rt, element, "attributes", get_attributes, None);
    acc(
        rt,
        element,
        "innerHTML",
        get_inner_html,
        Some(set_inner_html_fn),
    );
    acc(
        rt,
        element,
        "outerHTML",
        get_outer_html,
        Some(set_outer_html),
    );
    acc(rt, element, "shadowRoot", ret_null, None);
    method(rt, element, "getAttribute", get_attribute, 1);
    method(rt, element, "getAttributeNS", get_attribute_ns, 2);
    method(rt, element, "setAttribute", set_attribute, 2);
    method(rt, element, "setAttributeNS", set_attribute_ns, 3);
    method(rt, element, "removeAttribute", remove_attribute, 1);
    method(rt, element, "removeAttributeNS", remove_attribute_ns, 2);
    method(rt, element, "hasAttribute", has_attribute, 1);
    method(rt, element, "hasAttributeNS", has_attribute_ns, 2);
    method(rt, element, "hasAttributes", has_attributes, 0);
    method(rt, element, "toggleAttribute", toggle_attribute, 1);
    method(rt, element, "getAttributeNames", get_attribute_names, 0);
    method(rt, element, "insertAdjacentHTML", insert_adjacent_html, 2);
    method(
        rt,
        element,
        "insertAdjacentElement",
        insert_adjacent_element,
        2,
    );
    method(rt, element, "insertAdjacentText", insert_adjacent_text, 2);
    method(rt, element, "matches", matches, 1);
    method(rt, element, "webkitMatchesSelector", matches, 1);
    method(rt, element, "closest", closest, 1);
    method(rt, element, "setPointerCapture", noop, 1);
    method(rt, element, "releasePointerCapture", noop, 1);
    method(rt, element, "hasPointerCapture", ret_false, 1);
    method(rt, element, "getAnimations", ret_empty_array, 0);
    crate::geom::install(rt, element, html);

    // HTMLElement e SVGElement: estilo, foco.
    for p in [html, svg] {
        acc(rt, p, "style", get_style, Some(set_style));
        method(rt, p, "focus", focus, 0);
        method(rt, p, "blur", blur, 0);
        acc(rt, p, "tabIndex", get_tab_index, Some(set_tab_index));
    }
    acc(
        rt,
        html,
        "innerText",
        get_inner_text,
        Some(set_text_content_fn),
    );
    acc(rt, html, "outerText", get_inner_text, None);
    acc(rt, html, "isContentEditable", get_is_content_editable, None);

    // Atributos refletidos.
    for (i, (iface, prop, _, _)) in REFLECT.iter().enumerate() {
        let p = by_name(iface);
        E::define_accessor_data(
            rt,
            p,
            prop,
            reflect_get,
            Some(reflect_set),
            Value::Number(i as f64),
        );
    }
    for name in ["HTMLAnchorElement", "HTMLAreaElement"] {
        let p = by_name(name);
        for (part, f) in ANCHOR_PARTS {
            acc(rt, p, part, *f, None);
        }
    }

    // Formulários.
    for name in [
        "HTMLInputElement",
        "HTMLButtonElement",
        "HTMLSelectElement",
        "HTMLTextAreaElement",
        "HTMLOptionElement",
        "HTMLOutputElement",
    ] {
        let p = by_name(name);
        acc(rt, p, "value", get_value, Some(set_value));
        if name != "HTMLOptionElement" {
            acc(rt, p, "form", get_form, None);
            acc(rt, p, "labels", get_labels, None);
            method(rt, p, "checkValidity", ret_true, 0);
            method(rt, p, "reportValidity", ret_true, 0);
            method(rt, p, "setCustomValidity", noop, 1);
            acc(rt, p, "validationMessage", ret_empty_string, None);
            acc(rt, p, "willValidate", ret_true, None);
        }
    }
    for name in [
        "HTMLInputElement",
        "HTMLButtonElement",
        "HTMLSelectElement",
        "HTMLTextAreaElement",
    ] {
        let p = by_name(name);
        acc(rt, p, "type", get_type, Some(set_type));
    }
    for name in ["HTMLInputElement", "HTMLTextAreaElement"] {
        let p = by_name(name);
        method(rt, p, "select", select_all_fn, 0);
        method(rt, p, "setSelectionRange", set_selection_range_fn, 2);
        method(rt, p, "setRangeText", noop, 1);
        acc(
            rt,
            p,
            "selectionStart",
            get_selection_start,
            Some(set_selection_start),
        );
        acc(
            rt,
            p,
            "selectionEnd",
            get_selection_end,
            Some(set_selection_end),
        );
        acc(rt, p, "selectionDirection", ret_null, Some(noop));
    }
    let slot = by_name("HTMLSlotElement");
    method(rt, slot, "assignedNodes", assigned_nodes, 0);
    method(rt, slot, "assignedElements", assigned_elements, 0);
    acc(rt, element, "assignedSlot", get_assigned_slot, None);
    acc(rt, by_name("Text"), "assignedSlot", get_assigned_slot, None);
    let input = by_name("HTMLInputElement");
    acc(rt, input, "checked", get_checked, Some(set_checked));
    acc(rt, input, "indeterminate", ret_false, Some(noop));
    acc(rt, input, "files", get_files, None);
    acc(rt, input, "list", ret_null, None);
    let select = by_name("HTMLSelectElement");
    acc(
        rt,
        select,
        "selectedIndex",
        get_selected_index,
        Some(set_selected_index),
    );
    acc(rt, select, "options", get_options, None);
    acc(rt, select, "selectedOptions", get_options, None);
    let option = by_name("HTMLOptionElement");
    acc(rt, option, "selected", get_selected, Some(set_selected));
    acc(
        rt,
        option,
        "text",
        get_option_text,
        Some(set_text_content_fn),
    );
    acc(rt, option, "label", get_option_label, None);
    let form = by_name("HTMLFormElement");
    acc(rt, form, "elements", get_form_elements, None);
    method(rt, form, "submit", form_submit, 0);
    method(rt, form, "requestSubmit", form_request_submit, 0);
    method(rt, form, "reset", form_reset, 0);
    method(rt, form, "checkValidity", ret_true, 0);
    method(rt, form, "reportValidity", ret_true, 0);
    let textarea = by_name("HTMLTextAreaElement");
    acc(
        rt,
        textarea,
        "defaultValue",
        get_text_content,
        Some(set_text_content_fn),
    );

    let img = by_name("HTMLImageElement");
    acc(rt, img, "complete", get_complete, None);
    acc(rt, img, "naturalWidth", get_natural_width, None);
    acc(rt, img, "naturalHeight", get_natural_height, None);
    acc(rt, img, "width", get_img_width, Some(set_img_width));
    acc(rt, img, "height", get_img_height, Some(set_img_height));
    acc(rt, img, "currentSrc", get_current_src, None);

    let script = by_name("HTMLScriptElement");
    acc(
        rt,
        script,
        "text",
        get_script_text,
        Some(set_text_content_fn),
    );
    acc(
        rt,
        script,
        "async",
        get_script_async,
        Some(set_script_async),
    );
    for name in ["HTMLTitleElement", "HTMLAnchorElement"] {
        let p = by_name(name);
        acc(rt, p, "text", get_text_content, Some(set_text_content_fn));
    }
    let media = protos[I_MEDIA];
    acc(rt, media, "paused", media_paused, None);
    acc(rt, media, "ended", media_ended, None);
    acc(rt, media, "seeking", media_seeking, None);
    acc(
        rt,
        media,
        "currentTime",
        media_get_current_time,
        Some(media_set_current_time),
    );
    acc(rt, media, "duration", media_get_duration, None);
    acc(
        rt,
        media,
        "volume",
        media_get_volume,
        Some(media_set_volume_prop),
    );
    acc(rt, media, "readyState", media_get_ready_state, None);
    acc(
        rt,
        media,
        "muted",
        media_get_muted,
        Some(media_set_muted_prop),
    );
    method(rt, media, "pause", media_pause_fn, 0);
    method(rt, media, "load", media_load_fn, 0);
    method(rt, media, "canPlayType", media_can_play_type, 1);
    //Sem decodificador de quadros, a dimensão disponível é a dos atributos.
    let video = by_name("HTMLVideoElement");
    acc(rt, video, "videoWidth", get_video_width, None);
    acc(rt, video, "videoHeight", get_video_height, None);

    // CharacterData / Text.
    acc(rt, chardata, "data", get_data, Some(set_node_value));
    acc(rt, chardata, "length", get_length, None);
    method(rt, chardata, "appendData", append_data, 1);
    method(rt, chardata, "insertData", insert_data, 2);
    method(rt, chardata, "deleteData", delete_data, 2);
    method(rt, chardata, "replaceData", replace_data, 3);
    method(rt, chardata, "substringData", substring_data, 2);
    method(rt, text, "splitText", split_text, 1);
    acc(rt, text, "wholeText", whole_text, None);
    acc(rt, doctype, "name", get_node_name, None);

    // Document.
    acc(rt, document, "documentElement", doc_element, None);
    acc(rt, document, "head", doc_head, None);
    acc(rt, document, "body", doc_body, None);
    acc(rt, document, "title", doc_title, Some(doc_set_title));
    acc(rt, document, "URL", doc_url, None);
    acc(rt, document, "documentURI", doc_url, None);
    acc(rt, document, "readyState", doc_ready_state, None);
    acc(rt, document, "compatMode", doc_compat_mode, None);
    acc(rt, document, "activeElement", doc_active_element, None);
    acc(rt, document, "currentScript", doc_current_script, None);
    acc(rt, document, "doctype", doc_doctype, None);
    acc(rt, document, "forms", doc_forms, None);
    acc(rt, document, "images", doc_images, None);
    acc(rt, document, "links", doc_links, None);
    acc(rt, document, "scripts", doc_scripts, None);
    acc(rt, document, "cookie", get_cookie, Some(set_cookie));
    method(rt, document, "createElement", create_element, 1);
    method(rt, document, "createElementNS", create_element_ns, 2);
    method(rt, document, "createTextNode", create_text_node, 1);
    method(rt, document, "createComment", create_comment, 1);
    method(rt, document, "createDocumentFragment", create_fragment, 0);
    method(rt, document, "getElementById", get_element_by_id, 1);
    method(rt, document, "getElementsByName", get_elements_by_name, 1);
    method(rt, document, "importNode", import_node, 1);
    method(rt, document, "adoptNode", adopt_node, 1);
    method(rt, document, "hasFocus", has_focus, 0);
    method(rt, document, "write", doc_write, 1);
    method(rt, document, "writeln", doc_write, 1);
    method(rt, document, "open", noop, 0);
    method(rt, document, "close", noop, 0);
    method(rt, document, "execCommand", ret_false, 1);
    method(rt, document, "queryCommandSupported", ret_false, 1);
}

const NODE_CONSTANTS: &[(&str, u32)] = &[
    ("ELEMENT_NODE", 1),
    ("ATTRIBUTE_NODE", 2),
    ("TEXT_NODE", 3),
    ("CDATA_SECTION_NODE", 4),
    ("ENTITY_REFERENCE_NODE", 5),
    ("ENTITY_NODE", 6),
    ("PROCESSING_INSTRUCTION_NODE", 7),
    ("COMMENT_NODE", 8),
    ("DOCUMENT_NODE", 9),
    ("DOCUMENT_TYPE_NODE", 10),
    ("DOCUMENT_FRAGMENT_NODE", 11),
    ("NOTATION_NODE", 12),
    ("DOCUMENT_POSITION_DISCONNECTED", 1),
    ("DOCUMENT_POSITION_PRECEDING", 2),
    ("DOCUMENT_POSITION_FOLLOWING", 4),
    ("DOCUMENT_POSITION_CONTAINS", 8),
    ("DOCUMENT_POSITION_CONTAINED_BY", 16),
    ("DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC", 32),
];

pub(crate) fn node_constants() -> &'static [(&'static str, u32)] {
    NODE_CONSTANTS
}

fn sync_media_ui(s: &State, id: NodeId) {
    if let Some(st) = s.media.get(&id) {
        rush_layout::set_media_ui_state(
            id,
            Some(rush_layout::MediaUiState {
                current_time: st.current_time,
                duration: st.duration,
                paused: st.paused,
                muted: st.muted,
            }),
        );
    }
}

fn queue_media_event(s: &mut State, id: NodeId, kind: &'static str) {
    s.tasks.push_back(Task::Event {
        target: Target::Node(id),
        kind,
        bubbles: false,
    });
}

fn resolve_media_src(s: &State, id: NodeId) -> String {
    let raw = s
        .doc
        .element(id)
        .and_then(|e| {
            e.attr("src")
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        })
        .or_else(|| {
            s.doc.children(id).find_map(|c| {
                if s.doc.is_tag(c, "source") {
                    s.doc
                        .element(c)?
                        .attr("src")
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                        .map(str::to_string)
                } else {
                    None
                }
            })
        });
    match raw {
        Some(r) => s.loader.resolve(&s.url.href(), &r).unwrap_or(r),
        None => String::new(),
    }
}

pub(crate) fn media_load(s: &mut State, id: NodeId) {
    crate::mse::detach(s, id);
    let src = resolve_media_src(s, id);
    let default_muted = s.doc.element(id).is_some_and(|e| e.attr("muted").is_some());
    let has_external = {
        let st = s.media.entry(id).or_default();
        if st.src.is_empty() && default_muted {
            st.muted = true;
        }
        st.src = src.clone();
        st.current_time = 0.0;
        st.ended = false;
        st.paused = true;
        st.ready_state = 0;
        st.duration = f64::NAN;
        st.last_tick_ms = None;
        st.error = false;
        st.autoplay_started = false;
        st.seeking = false;
        st.reported_at = None;
        st.has_external_engine
    };
    if crate::mse::attach_if_mse(s, id, &src) {
        queue_media_event(s, id, "emptied");
        queue_media_event(s, id, "loadstart");
        sync_media_ui(s, id);
        s.doc.touch();
        return;
    }
    if !src.is_empty() {
        s.media_cmds.push((id.0, crate::state::MediaCmd::Load(src)));
        if !has_external {
            if let Some(st) = s.media.get_mut(&id) {
                st.ready_state = 4;
                if !st.duration.is_finite() {
                    st.duration = 10.0;
                }
            }
            queue_media_event(s, id, "loadedmetadata");
            queue_media_event(s, id, "canplay");
        }
    }
    sync_media_ui(s, id);
    s.doc.touch();
}

pub(crate) fn media_play_node(s: &mut State, id: NodeId) {
    let needs_load = s.media.get(&id).map_or(true, |st| st.src.is_empty());
    if needs_load {
        let src = resolve_media_src(s, id);
        if !src.is_empty() {
            media_load(s, id);
        }
    }
    let now = s.now();
    let was_paused = {
        let st = s.media.entry(id).or_default();
        if st.ended {
            st.current_time = 0.0;
            st.ended = false;
        }
        let wp = st.paused;
        st.paused = false;
        st.last_tick_ms = Some(now);
        wp
    };
    s.media_cmds.push((id.0, crate::state::MediaCmd::Play));
    if was_paused {
        queue_media_event(s, id, "play");
    }
    sync_media_ui(s, id);
    s.doc.touch();
}

pub(crate) fn media_pause_node(s: &mut State, id: NodeId) {
    let was_paused = {
        let st = s.media.entry(id).or_default();
        let wp = st.paused;
        st.paused = true;
        st.last_tick_ms = None;
        wp
    };
    s.media_cmds.push((id.0, crate::state::MediaCmd::Pause));
    if !was_paused {
        queue_media_event(s, id, "pause");
    }
    sync_media_ui(s, id);
    s.doc.touch();
}

pub(crate) fn media_seek_node(s: &mut State, id: NodeId, time_secs: f64) {
    let clamped = {
        let st = s.media.entry(id).or_default();
        let mut t = if time_secs.is_finite() && time_secs >= 0.0 {
            time_secs
        } else {
            0.0
        };
        if st.duration.is_finite() && st.duration >= 0.0 {
            t = t.min(st.duration);
        }
        st.current_time = t;
        st.ended = false;
        st.seeking = true;
        st.reported_at = None;
        t
    };
    s.media_cmds
        .push((id.0, crate::state::MediaCmd::Seek(clamped)));
    queue_media_event(s, id, "seeking");
    let mse = s.media.get(&id).is_some_and(|st| st.mse.is_some());
    if mse {
        // `seeked` quando houver dados no novo ponto (`update_ready`).
        if let Some(st) = s.media.get_mut(&id) {
            if st.ready_state > 1 {
                st.ready_state = 1;
            }
        }
        s.tasks.push_back(Task::MediaCheck(id));
    } else {
        if let Some(st) = s.media.get_mut(&id) {
            st.seeking = false;
        }
        queue_media_event(s, id, "seeked");
        queue_media_event(s, id, "timeupdate");
    }
    sync_media_ui(s, id);
    s.doc.touch();
}

pub(crate) fn media_toggle_mute_node(s: &mut State, id: NodeId) {
    let (vol, muted) = {
        let st = s.media.entry(id).or_default();
        st.muted = !st.muted;
        (st.volume, st.muted)
    };
    s.media_cmds
        .push((id.0, crate::state::MediaCmd::SetVolume(vol, muted)));
    queue_media_event(s, id, "volumechange");
    sync_media_ui(s, id);
    s.doc.touch();
}

pub(crate) fn media_tick(s: &mut State) {
    let now = s.now();
    let playing_ids: Vec<NodeId> = s
        .media
        .iter()
        .filter(|(_, st)| !st.paused && !st.has_external_engine)
        .map(|(&id, _)| id)
        .collect();
    for id in playing_ids {
        let is_loop = s.doc.element(id).is_some_and(|e| e.attr("loop").is_some());
        let mut events: Vec<&'static str> = Vec::new();
        if let Some(st) = s.media.get_mut(&id) {
            let prev = st.last_tick_ms.unwrap_or(now);
            let dt = ((now - prev) / 1000.0).max(0.0);
            st.last_tick_ms = Some(now);
            if dt > 0.0 {
                st.current_time += dt;
                if st.duration.is_finite() && st.current_time >= st.duration {
                    if is_loop {
                        st.current_time = 0.0;
                        events.push("timeupdate");
                    } else {
                        st.current_time = st.duration;
                        st.paused = true;
                        st.ended = true;
                        st.last_tick_ms = None;
                        events.push("timeupdate");
                        events.push("pause");
                        events.push("ended");
                    }
                } else {
                    events.push("timeupdate");
                }
            }
        }
        for kind in events {
            queue_media_event(s, id, kind);
        }
        sync_media_ui(s, id);
        s.doc.touch();
    }
}

pub(crate) fn media_play_js(rt: &mut Runtime, _this: Value, args: &[Value]) -> R {
    let id = this_node(rt, arg(args, 0))?;
    with(|s| media_play_node(s, id));
    Ok(Value::Undefined)
}

pub(crate) fn media_set_rate_js(rt: &mut Runtime, _this: Value, args: &[Value]) -> R {
    let id = this_node(rt, arg(args, 0))?;
    let rate = num_arg(rt, args, 1)?;
    let rate = if rate.is_finite() {
        rate.clamp(0.0625, 16.0)
    } else {
        1.0
    };
    with(|s| {
        s.media_cmds
            .push((id.0, crate::MediaCmd::SetPlaybackRate(rate)));
    });
    Ok(Value::Undefined)
}

fn media_pause_fn(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    with(|s| media_pause_node(s, id));
    Ok(Value::Undefined)
}

fn media_load_fn(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    with(|s| media_load(s, id));
    Ok(Value::Undefined)
}

fn media_paused(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    Ok(Value::Bool(with(|s| {
        s.media.get(&id).map_or(true, |st| st.paused)
    })))
}

fn media_ended(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    Ok(Value::Bool(with(|s| {
        s.media.get(&id).is_some_and(|st| st.ended)
    })))
}

fn media_get_current_time(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    Ok(Value::Number(with(|s| {
        let now = s.now();
        s.media.get(&id).map_or(0.0, |st| {
            // O motor avisa algumas vezes por segundo; entre um aviso e
            // outro o tempo anda com o relógio (as páginas leem
            // `currentTime` a cada quadro).
            match st.reported_at {
                Some(at) if !st.paused && !st.seeking && st.ready_state >= 3 => {
                    let t = st.current_time + ((now - at) / 1000.0).clamp(0.0, 0.5);
                    if st.duration.is_finite() {
                        t.min(st.duration)
                    } else {
                        t
                    }
                }
                _ => st.current_time,
            }
        })
    })))
}

fn media_set_current_time(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let v = match arg(args, 0) {
        Value::Number(n) => n,
        other => to_str(rt, other)?.trim().parse::<f64>().unwrap_or(0.0),
    };
    with(|s| media_seek_node(s, id, v));
    Ok(Value::Undefined)
}

fn media_get_duration(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    Ok(Value::Number(with(|s| {
        s.media.get(&id).map_or(f64::NAN, |st| st.duration)
    })))
}

fn media_get_ready_state(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    Ok(Value::Number(with(|s| {
        s.media.get(&id).map_or(0.0, |st| st.ready_state as f64)
    })))
}

fn media_get_volume(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    Ok(Value::Number(with(|s| {
        s.media.get(&id).map_or(1.0, |st| st.volume as f64)
    })))
}

fn media_set_volume_prop(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let v = match arg(args, 0) {
        Value::Number(n) => n,
        other => to_str(rt, other)?.trim().parse::<f64>().unwrap_or(1.0),
    };
    let vol = if v.is_finite() {
        (v as f32).clamp(0.0, 1.0)
    } else {
        1.0
    };
    with(|s| {
        let (changed, muted) = {
            let st = s.media.entry(id).or_default();
            let ch = (st.volume - vol).abs() > 1e-6;
            st.volume = vol;
            (ch, st.muted)
        };
        if changed {
            s.media_cmds
                .push((id.0, crate::state::MediaCmd::SetVolume(vol, muted)));
            queue_media_event(s, id, "volumechange");
        }
    });
    Ok(Value::Undefined)
}

fn media_get_muted(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    Ok(Value::Bool(with(|s| {
        if let Some(st) = s.media.get(&id) {
            st.muted
        } else {
            s.doc.element(id).is_some_and(|e| e.attr("muted").is_some())
        }
    })))
}

fn media_set_muted_prop(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let muted = rt_bool(rt, arg(args, 0));
    if muted {
        set_attr(rt, id, "muted", "");
    } else {
        remove_attr(rt, id, "muted");
    }
    with(|s| {
        let (changed, vol) = {
            let st = s.media.entry(id).or_default();
            let ch = st.muted != muted;
            st.muted = muted;
            (ch, st.volume)
        };
        if changed {
            s.media_cmds
                .push((id.0, crate::state::MediaCmd::SetVolume(vol, muted)));
            queue_media_event(s, id, "volumechange");
            sync_media_ui(s, id);
            s.doc.touch();
        }
    });
    Ok(Value::Undefined)
}

fn media_can_play_type(rt: &mut Runtime, _this: Value, args: &[Value]) -> R {
    let ty = str_arg(rt, args, 0)?;
    Ok(rt.new_string(rush_media::codecs::can_play_type(&ty)))
}

/// Instala o protótipo do `CSSStyleDeclaration` e do `DOMTokenList`.
pub(crate) fn install_style(rt: &mut Runtime, style_proto: Value, token_proto: Value) {
    for (i, name) in style_decl::PROPERTIES.iter().enumerate() {
        let data = Value::Number(i as f64);
        let camel = style_decl::css_to_camel(name);
        E::define_accessor_data(
            rt,
            style_proto,
            &camel,
            style_prop_get,
            Some(style_prop_set),
            data,
        );
        if let Some(rest) = camel.strip_prefix("Webkit") {
            let lower = format!("webkit{rest}");
            E::define_accessor_data(
                rt,
                style_proto,
                &lower,
                style_prop_get,
                Some(style_prop_set),
                data,
            );
        }
        if name.contains('-') {
            E::define_accessor_data(
                rt,
                style_proto,
                name,
                style_prop_get,
                Some(style_prop_set),
                data,
            );
        }
    }
    method(rt, style_proto, "setProperty", style_set_property, 2);
    method(
        rt,
        style_proto,
        "getPropertyValue",
        style_get_property_value,
        1,
    );
    method(
        rt,
        style_proto,
        "getPropertyPriority",
        style_get_priority,
        1,
    );
    method(rt, style_proto, "removeProperty", style_remove_property, 1);
    method(rt, style_proto, "item", style_item, 1);
    acc(
        rt,
        style_proto,
        "cssText",
        style_css_text,
        Some(style_set_css_text),
    );
    acc(rt, style_proto, "length", style_length, None);
    acc(rt, style_proto, "parentRule", style_parent_rule, None);

    method(rt, token_proto, "add", cl_add, 1);
    method(rt, token_proto, "remove", cl_remove, 1);
    method(rt, token_proto, "toggle", cl_toggle, 1);
    method(rt, token_proto, "contains", cl_contains, 1);
    method(rt, token_proto, "replace", cl_replace, 2);
    method(rt, token_proto, "item", cl_item, 1);
    method(rt, token_proto, "supports", ret_true, 1);
    method(rt, token_proto, "__tokens", cl_tokens, 0);
    method(rt, token_proto, "toString", cl_value, 0);
    acc(rt, token_proto, "length", cl_length, None);
    acc(rt, token_proto, "value", cl_value, Some(cl_set_value));
}
