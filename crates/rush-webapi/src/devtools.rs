//! Agente das ferramentas de desenvolvedor dentro do runtime da página:
//! guarda as mensagens do `console` (com os valores, para expandir depois)
//! desde o começo do carregamento, os erros não tratados e as rejeições de
//! promessa; avalia expressões no contexto da página; descreve objetos sob
//! demanda; edita o DOM pelos mesmos caminhos do JS (observadores e
//! wrappers continuam consistentes).
//!
//! Nada disso é visível para a página: o ajudante em JS (`devtools.js`) é
//! avaliado antes dos scripts dela e só o Rust segura o objeto que ele
//! devolve. Sem ninguém olhando, o custo é uma entrada num anel limitado
//! por chamada do `console`.

use std::collections::{HashMap, VecDeque};

use rush_dom::NodeId;
use rush_engine::Page;
use rush_js::embed as E;
use rush_js::{JsError, Root, Runtime, Value};

use crate::state::with;
use crate::{checkpoint, dom, scripts, wrap, WebRuntime};

const HELPER: &str = include_str!("devtools.js");
/// Mensagens guardadas por página (as mais velhas saem).
const MAX_ENTRIES: usize = 1000;
/// Argumentos guardados por mensagem.
const MAX_ARGS: usize = 32;
/// Objetos registrados para expandir; acima disso a tabela recomeça.
const MAX_OBJECTS: usize = 100_000;

struct Entry {
    seq: u64,
    level: &'static str,
    kind: &'static str,
    text: String,
    args: Vec<Root>,
    time: f64,
    stack: String,
    url: String,
    line: u32,
    col: u32,
    depth: u32,
}

/// Estado do agente (um por página).
#[derive(Default)]
pub(crate) struct Agent {
    entries: VecDeque<Entry>,
    next_seq: u64,
    /// Próxima mensagem a entregar como evento (com o painel aberto).
    sent_seq: u64,
    /// Número → objeto registrado (para expandir) e o inverso pelo índice
    /// do objeto no heap.
    objects: HashMap<u32, Root>,
    by_index: HashMap<u32, u32>,
    next_obj: u32,
    helper: Option<Root>,
    attached: bool,
    depth: u32,
}

impl Agent {
    fn push(&mut self, rt: &mut Runtime, mut e: Entry) {
        e.seq = self.next_seq;
        self.next_seq += 1;
        e.depth = self.depth;
        if self.entries.len() >= MAX_ENTRIES {
            if let Some(old) = self.entries.pop_front() {
                for r in old.args {
                    rt.unroot(r);
                }
            }
        }
        self.entries.push_back(e);
    }

    fn clear_entries(&mut self, rt: &mut Runtime) {
        for e in self.entries.drain(..) {
            for r in e.args {
                rt.unroot(r);
            }
        }
        self.depth = 0;
    }

    fn release_objects(&mut self, rt: &mut Runtime) {
        for (_, r) in self.objects.drain() {
            rt.unroot(r);
        }
        self.by_index.clear();
    }
}

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

// ------------------------------------------------------------ captura

/// Gancho do `console` (instalado no runtime da página).
pub(crate) fn on_console(rt: &mut Runtime, kind: &'static str, msg: &str, args: &[Value]) {
    match kind {
        "groupEnd" => {
            with(|s| s.devtools.depth = s.devtools.depth.saturating_sub(1));
            return;
        }
        "clear" => {
            let mut a = with(|s| std::mem::take(&mut s.devtools));
            a.clear_entries(rt);
            a.push(
                rt,
                Entry {
                    seq: 0,
                    level: "log",
                    kind: "clear",
                    text: "O console foi limpo".into(),
                    args: Vec::new(),
                    time: now_ms(),
                    stack: String::new(),
                    url: String::new(),
                    line: 0,
                    col: 0,
                    depth: 0,
                },
            );
            with(|s| s.devtools = a);
            return;
        }
        _ => {}
    }
    let level = match kind {
        "info" => "info",
        "warn" => "warn",
        "error" | "assert" => "error",
        "debug" | "trace" => "debug",
        _ => "log",
    };
    let (url, line, col) = rt.caller_location().unwrap_or_default();
    let stack = if matches!(kind, "trace" | "error" | "warn" | "assert") {
        rt.current_stack()
    } else {
        String::new()
    };
    let roots: Vec<Root> = args.iter().take(MAX_ARGS).map(|&v| rt.root(v)).collect();
    let mut a = with(|s| std::mem::take(&mut s.devtools));
    a.push(
        rt,
        Entry {
            seq: 0,
            level,
            kind,
            text: msg.chars().take(64 << 10).collect(),
            args: roots,
            time: now_ms(),
            stack,
            url,
            line,
            col,
            depth: 0,
        },
    );
    if kind == "group" {
        a.depth = (a.depth + 1).min(32);
    }
    with(|s| s.devtools = a);
}

/// Erro não tratado (`report_error`) ou rejeição de promessa sem
/// tratador (`N.error(texto, motivo)` do prelúdio).
pub(crate) fn record_error(
    rt: &mut Runtime,
    kind: &'static str,
    text: &str,
    value: Value,
    stack: &str,
) {
    let root = rt.root(value);
    let (url, line, col) = rt.caller_location().unwrap_or_default();
    let mut a = with(|s| std::mem::take(&mut s.devtools));
    a.push(
        rt,
        Entry {
            seq: 0,
            level: "error",
            kind,
            text: text.chars().take(64 << 10).collect(),
            args: vec![root],
            time: now_ms(),
            stack: stack.to_string(),
            url,
            line,
            col,
            depth: 0,
        },
    );
    with(|s| s.devtools = a);
}

pub(crate) fn record_exception(rt: &mut Runtime, e: &JsError) {
    let text = format!("Uncaught {}", e.to_string().lines().next().unwrap_or(""));
    record_error(rt, "exception", &text, e.value, &e.stack);
}

// ------------------------------------------------------------ ajudante

fn reg(rt: &mut Runtime, _: Value, args: &[Value]) -> Result<Value, Value> {
    let v = dom::arg(args, 0);
    let Some(index) = E::object_index(v) else {
        return Ok(Value::Number(-1.0));
    };
    if let Some(id) = with(|s| s.devtools.by_index.get(&index).copied()) {
        return Ok(Value::Number(id as f64));
    }
    let full = with(|s| s.devtools.objects.len() >= MAX_OBJECTS);
    if full {
        let mut a = with(|s| std::mem::take(&mut s.devtools));
        a.release_objects(rt);
        with(|s| s.devtools = a);
    }
    let r = rt.root(v);
    let id = with(|s| {
        let a = &mut s.devtools;
        a.next_obj += 1;
        let id = a.next_obj;
        a.objects.insert(id, r);
        a.by_index.insert(index, id);
        id
    });
    Ok(Value::Number(id as f64))
}

fn nid(rt: &mut Runtime, _: Value, args: &[Value]) -> Result<Value, Value> {
    let v = dom::arg(args, 0);
    Ok(Value::Number(
        wrap::node_of(rt, v).map_or(-1.0, |n| n.0 as f64),
    ))
}

/// Avalia o ajudante (antes dos scripts da página).
pub(crate) fn install(rt: &mut Runtime) {
    let holder = rt.new_object();
    rt.define_function(holder, "reg", reg, 1);
    rt.define_function(holder, "nid", nid, 1);
    let (Ok(r), Ok(n)) = (rt.get(holder, "reg"), rt.get(holder, "nid")) else {
        return;
    };
    let Ok(f) = rt.eval_script(HELPER, "rush:devtools") else {
        return;
    };
    let g = rt.global();
    if let Ok(h @ Value::Object(_)) = rt.call(f, g, &[r, n]) {
        let root = rt.root(h);
        with(|s| s.devtools.helper = Some(root));
    }
}

/// Chama `helper[name](args)` e devolve o texto (JSON) que ela devolve.
pub(crate) fn helper_call(rt: &mut Runtime, name: &str, args: &[Value]) -> Option<String> {
    let h = with(|s| s.devtools.helper).map(|r| rt.rooted(r))?;
    let f = rt.get(h, name).ok()?;
    let v = rt.call(f, h, args).ok()?;
    match v {
        Value::String(_) => Some(rt.display(v)),
        _ => None,
    }
}

/// Como [`helper_call`], com o texto da exceção.
fn helper_try(rt: &mut Runtime, name: &str, args: &[Value]) -> Result<String, String> {
    let h = with(|s| s.devtools.helper)
        .map(|r| rt.rooted(r))
        .ok_or("sem o agente da página")?;
    let f = rt.get(h, name).map_err(|e| e.to_string())?;
    let v = rt.call(f, h, args).map_err(|e| e.to_string())?;
    Ok(rt.display(v))
}

pub(crate) fn props(rt: &mut Runtime, id: u32) -> Option<String> {
    let r = with(|s| s.devtools.objects.get(&id).copied())?;
    let v = rt.rooted(r);
    helper_call(rt, "props", &[v])
}

fn helper_value(rt: &mut Runtime, name: &str) -> Value {
    let Some(h) = with(|s| s.devtools.helper).map(|r| rt.rooted(r)) else {
        return Value::Undefined;
    };
    rt.get(h, name).unwrap_or(Value::Undefined)
}

/// Texto JSON com aspas e escapes.
pub(crate) fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '\u{2028}' || c == '\u{2029}' => {
                out.push_str(&format!("\\u{:04x}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Nomes da linha de comando do console (só durante a avaliação, e só
/// se a página não tem um global com o mesmo nome).
const CMDLINE: &[&str] = &["$0", "$", "$$", "keys", "values", "clear", "copy"];

fn copy_native(rt: &mut Runtime, _: Value, args: &[Value]) -> Result<Value, Value> {
    let v = dom::arg(args, 0);
    let text = match v {
        Value::String(_) => rt.display(v),
        _ => helper_call(rt, "describe", &[v]).unwrap_or_default(),
    };
    with(|s| s.clipboard_out = Some(text));
    Ok(Value::Undefined)
}

// ---------------------------------------------------- API do embutidor

impl WebRuntime {
    /// O painel abriu (`true`) ou fechou: fechado, os objetos registrados
    /// para expandir são soltos (as mensagens ficam).
    pub fn devtools_attach(&mut self, page: &mut Page, on: bool) {
        self.inside(page, |rt| {
            let mut a = with(|s| std::mem::take(&mut s.devtools));
            a.attached = on;
            if !on {
                a.release_objects(rt);
            }
            a.sent_seq = a.next_seq;
            with(|s| s.devtools = a);
        });
    }

    /// O painel editou uma folha de estilos: `getComputedStyle` recalcula.
    pub fn devtools_sheets_edited(&mut self) {
        self.st_mut().sheets_gen += 1;
    }

    /// Há mensagens novas para entregar ao painel aberto?
    pub fn devtools_pending(&self) -> bool {
        let a = &self.st().devtools;
        a.attached && a.sent_seq < a.next_seq
    }

    /// Mensagens com número a partir de `since` (JSON: lista de
    /// `{seq, level, kind, text, args, time, stack, url, line, col, depth}`).
    pub fn devtools_messages(&mut self, page: &mut Page, since: u64) -> String {
        self.inside(page, |rt| messages_json(rt, since))
    }

    /// Mensagens que ainda não viraram evento (painel aberto).
    pub fn devtools_take_new(&mut self, page: &mut Page) -> Option<String> {
        if !self.devtools_pending() {
            return None;
        }
        self.inside(page, |rt| {
            let since = with(|s| {
                let a = &mut s.devtools;
                let since = a.sent_seq;
                a.sent_seq = a.next_seq;
                since
            });
            Some(messages_json(rt, since))
        })
    }

    /// Apaga as mensagens guardadas (botão "limpar" do painel).
    pub fn devtools_clear(&mut self, page: &mut Page) {
        self.inside(page, |rt| {
            let mut a = with(|s| std::mem::take(&mut s.devtools));
            a.clear_entries(rt);
            a.release_objects(rt);
            a.sent_seq = a.next_seq;
            with(|s| s.devtools = a);
        });
    }

    /// Propriedades de um objeto registrado (JSON), ou `None` se o objeto
    /// já foi solto.
    pub fn devtools_props(&mut self, page: &mut Page, id: u32) -> Option<String> {
        self.inside(page, |rt| props(rt, id))
    }

    /// Avalia `src` no contexto global da página (`$0` = `selected`). JSON
    /// `{result}` ou `{exception, text}`.
    pub fn devtools_eval(
        &mut self,
        page: &mut Page,
        src: &str,
        selected: Option<NodeId>,
    ) -> String {
        let out = self.inside(page, |rt| {
            let g = rt.global();
            let mut added = Vec::new();
            for name in CMDLINE {
                if E::has_property(rt, g, name) {
                    continue;
                }
                let v = match *name {
                    "$0" => wrap::wrap_opt(rt, selected),
                    "clear" => {
                        let c = rt.get(g, "console").unwrap_or(Value::Undefined);
                        rt.get(c, "clear").unwrap_or(Value::Undefined)
                    }
                    "copy" => {
                        let holder = rt.new_object();
                        rt.define_function(holder, "copy", copy_native, 1);
                        rt.get(holder, "copy").unwrap_or(Value::Undefined)
                    }
                    n => helper_value(rt, n),
                };
                E::define_value(rt, g, name, v, false);
                added.push(*name);
            }
            let trimmed = src.trim();
            // `{a: 1}` é objeto, não bloco (como nos navegadores).
            let mut r = if trimmed.starts_with('{') && trimmed.ends_with('}') {
                rt.eval_script(&format!("({trimmed})"), "VM")
                    .or_else(|_| rt.eval_script(src, "VM"))
            } else {
                rt.eval_script(src, "VM")
            };
            if r.is_err() && trimmed.starts_with("await ") {
                r = rt.eval_script(&format!("(async () => ({}))()", &trimmed[6..]), "VM");
            }
            for name in added {
                E::delete(rt, g, name);
            }
            let out = match r {
                Ok(v) => {
                    let d = helper_call(rt, "describe", &[v]).unwrap_or_else(|| "null".into());
                    format!("{{\"result\":{d}}}")
                }
                Err(e) => {
                    let d =
                        helper_call(rt, "describe", &[e.value]).unwrap_or_else(|| "null".into());
                    let mut text = format!("Uncaught {e}");
                    if !e.stack.is_empty() && !text.contains(&e.stack) {
                        text.push('\n');
                        text.push_str(&e.stack);
                    }
                    format!("{{\"exception\":{d},\"text\":{}}}", json_str(&text))
                }
            };
            checkpoint(rt);
            scripts::pump(rt);
            out
        });
        out
    }

    /// Nomes para o autocompletar de `base.` (`base` vazio: globais). Só
    /// caminhos simples (`a.b.c`) são avaliados.
    pub fn devtools_complete(&mut self, page: &mut Page, base: &str) -> String {
        let base = base.trim();
        let simple = base.is_empty()
            || base.split('.').all(|p| {
                let mut c = p.chars();
                c.next()
                    .is_some_and(|f| f.is_ascii_alphabetic() || f == '_' || f == '$')
                    && c.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '$')
            });
        if !simple {
            return "[]".into();
        }
        self.inside(page, |rt| {
            let v = if base.is_empty() {
                rt.global()
            } else {
                match rt.eval_script(base, "VM") {
                    Ok(v) => v,
                    Err(_) => return "[]".to_string(),
                }
            };
            helper_call(rt, "complete", &[v]).unwrap_or_else(|| "[]".into())
        })
    }

    /// `el.setAttribute(name, value)` (ou `removeAttribute` com `None`).
    pub fn devtools_set_attr(
        &mut self,
        page: &mut Page,
        node: NodeId,
        name: &str,
        value: Option<&str>,
    ) {
        self.inside(page, |rt| {
            if with(|s| s.doc.element(node).is_none()) {
                return;
            }
            match value {
                Some(v) => dom::set_attr(rt, node, name, v),
                None => dom::remove_attr(rt, node, name),
            }
            checkpoint(rt);
            scripts::pump(rt);
        });
    }

    /// Troca o texto de um nó de texto (ou o conteúdo de um elemento).
    pub fn devtools_set_text(&mut self, page: &mut Page, node: NodeId, text: &str) {
        self.inside(page, |rt| {
            let _ = dom::set_text_content(rt, node, text);
            checkpoint(rt);
            scripts::pump(rt);
        });
    }

    /// Remove o nó da árvore.
    pub fn devtools_remove(&mut self, page: &mut Page, node: NodeId) {
        self.inside(page, |rt| {
            if node == NodeId::ROOT {
                return;
            }
            dom::remove(rt, node);
            checkpoint(rt);
            scripts::pump(rt);
        });
    }

    /// Descrição (JSON) do objeto JS de um nó, para "guardar como global"
    /// ou expandir no console.
    pub fn devtools_node_object(&mut self, page: &mut Page, node: NodeId) -> String {
        self.inside(page, |rt| {
            let v = wrap::wrap(rt, node);
            helper_call(rt, "describe", &[v]).unwrap_or_else(|| "null".into())
        })
    }

    /// Estilos computados de um elemento como o `getComputedStyle` os
    /// serializa (JSON: lista de `[nome, valor]`, em ordem alfabética).
    pub fn devtools_computed(&mut self, page: &mut Page, node: NodeId) -> String {
        self.inside(page, |_| {
            with(|s| {
                if s.doc.element(node).is_none() {
                    return "[]".to_string();
                }
                let mut names: Vec<&str> = crate::style_decl::PROPERTIES.to_vec();
                names.sort_unstable();
                names.dedup();
                let mut out = String::from("[");
                for (i, n) in names.iter().enumerate() {
                    let v = crate::computed::value(s, node, n);
                    if i > 0 {
                        out.push(',');
                    }
                    out.push('[');
                    out.push_str(&json_str(n));
                    out.push(',');
                    out.push_str(&json_str(&v));
                    out.push(']');
                }
                out.push(']');
                out
            })
        })
    }

    /// `localStorage` (`"local"`) ou `sessionStorage` (`"session"`) da
    /// página: lista, grava, apaga ou esvazia. Devolve o que ficou (JSON:
    /// lista de `[chave, valor]`).
    pub fn devtools_storage(
        &mut self,
        page: &mut Page,
        area: &str,
        op: &str,
        key: &str,
        value: &str,
    ) -> Result<String, String> {
        self.inside(page, |rt| {
            let args: Vec<Value> = [area, op, key, value]
                .iter()
                .map(|s| rt.new_string(s))
                .collect();
            let r = helper_try(rt, "storage", &args);
            checkpoint(rt);
            r
        })
    }

    /// Nós que casam um seletor CSS ou uma expressão XPath.
    pub fn devtools_find(&mut self, page: &mut Page, query: &str) -> Vec<NodeId> {
        self.inside(page, |rt| {
            let q = rt.new_string(query);
            let list = helper_call(rt, "find", &[q]).unwrap_or_default();
            list.trim_matches(['[', ']'])
                .split(',')
                .filter_map(|n| n.trim().parse().ok().map(NodeId))
                .collect()
        })
    }

    /// `el.outerHTML = html` (editar como HTML).
    pub fn devtools_set_outer_html(
        &mut self,
        page: &mut Page,
        node: NodeId,
        html: &str,
    ) -> Result<(), String> {
        self.inside(page, |rt| {
            let el = wrap::wrap(rt, node);
            let v = rt.new_string(html);
            let r = rt.set(el, "outerHTML", v).map_err(|e| e.to_string());
            checkpoint(rt);
            scripts::pump(rt);
            r
        })
    }
}

fn messages_json(rt: &mut Runtime, since: u64) -> String {
    // As raízes dos argumentos: copiadas para fora do estado antes de
    // chamar o ajudante (que chama `reg`, que mexe no estado).
    let list: Vec<(String, &'static str, Vec<Root>)> = with(|s| {
        s.devtools
            .entries
            .iter()
            .filter(|e| e.seq >= since)
            .map(|e| {
                let head = format!(
                    "{{\"seq\":{},\"level\":\"{}\",\"kind\":\"{}\",\"text\":{},\"time\":{},\"stack\":{},\"url\":{},\"line\":{},\"col\":{},\"depth\":{}",
                    e.seq,
                    e.level,
                    e.kind,
                    json_str(&e.text),
                    e.time.round(),
                    json_str(&e.stack),
                    json_str(&e.url),
                    e.line,
                    e.col,
                    e.depth
                );
                (head, e.kind, e.args.clone())
            })
            .collect()
    });
    let mut out = String::from("[");
    for (i, (head, kind, args)) in list.into_iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&head);
        let vals: Vec<Value> = args.iter().map(|&r| rt.rooted(r)).collect();
        let arr = rt.new_array(&vals);
        let k = rt.new_string(kind);
        let a = helper_call(rt, "args", &[arr, k]).unwrap_or_else(|| "[]".into());
        out.push_str(",\"args\":");
        out.push_str(&a);
        out.push('}');
    }
    out.push(']');
    out
}
