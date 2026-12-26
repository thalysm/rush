//! Execução de `<script>`.
//!
//! O documento chega inteiro (o motor não analisa o HTML aos poucos), então
//! a ordem do navegador é reproduzida assim:
//!
//! 1. scripts clássicos do parser, sem `async`/`defer`, em ordem (cada um
//!    espera o anterior; os externos são todos pedidos de uma vez, como o
//!    *preload scanner* faz);
//! 2. `defer` e módulos sem `async`, em ordem;
//! 3. `DOMContentLoaded`;
//! 4. `async` (clássicos e módulos) quando chegam;
//! 5. `load` quando não há mais scripts do parser nem folhas pendentes.
//!
//! Scripts inseridos por JS: inline roda na hora; externos e módulos rodam
//! quando chegam, ou, com `async = false`, na ordem em que entraram. `type` desconhecido (JSON, `importmap`, templates) não
//! roda; `nomodule` é ignorado, já que módulos são suportados.

use std::time::Instant;

use rush_dom::NodeId;
use rush_js::Runtime;

use crate::dom::fire;
use crate::state::{with, ReadyState, ScriptMode, ScriptRec, ScriptStatus, State, Target};

/// Tipo de um `<script>`: `Some(false)` clássico, `Some(true)` módulo,
/// `None` não executa.
fn script_kind(s: &State, id: NodeId) -> Option<bool> {
    let e = s.doc.element(id)?;
    let t = e.attr("type").map(|t| t.trim().to_ascii_lowercase());
    match t.as_deref() {
        None | Some("") => {}
        Some("module") => return Some(true),
        Some(t) if is_js_mime(t) => {}
        _ => return None,
    }
    if let Some(l) = e.attr("language") {
        if !l.is_empty() && !l.eq_ignore_ascii_case("javascript") && e.attr("type").is_none() {
            return None;
        }
    }
    if e.attr("nomodule").is_some() {
        return None;
    }
    Some(false)
}

fn is_js_mime(t: &str) -> bool {
    rush_csp::is_javascript(t.split(';').next().unwrap_or("").trim())
}

/// O elemento `id` pode rodar o script `url` (ou o texto dele)?
fn may_run(s: &mut State, id: NodeId, url: Option<&str>) -> bool {
    let Some(e) = s.doc.element(id).filter(|_| s.policy.any()) else {
        return true;
    };
    let by = rush_engine::asker_of(e, s.writing);
    let ok = match url {
        Some(u) => s.policy.fetch(rush_csp::Kind::Script, u, false, &by),
        None => {
            let code = s.doc.text_content(id);
            s.policy.inline(rush_csp::Inline::Script, &by.nonce, &code)
        }
    };
    if ok && !by.nonce.is_empty() {
        s.script_nonce = by.nonce;
    }
    ok
}

/// Um script do parser que vem antes de `idx` na página ainda não rodou: o
/// parser nem teria chegado a `idx`, por mais cedo que ele chegue da rede.
fn behind(s: &State, idx: usize) -> bool {
    let parsed = s.parser_script_count == 0 || idx < s.parser_script_count;
    parsed && s.parser_queue.iter().any(|&q| q < idx)
}

/// Solta os `async` que o parser já alcançou.
fn reach(s: &mut State) {
    for idx in std::mem::take(&mut s.early_async) {
        arrived(s, idx);
    }
}

/// O script `idx` chegou (ou falhou): os `async` rodam já; os inseridos com
/// `async = false`, na vez deles. Os do parser quem chama é [`pump`].
fn arrived(s: &mut State, idx: usize) {
    match s.scripts[idx].mode {
        ScriptMode::Async if behind(s, idx) => s.early_async.push(idx),
        ScriptMode::Async => s.tasks.push_back(crate::state::Task::Script(idx)),
        ScriptMode::Ordered => {
            while let Some(&i) = s.ordered_queue.front() {
                if s.scripts[i].status == ScriptStatus::Fetching {
                    break;
                }
                s.ordered_queue.pop_front();
                s.tasks.push_back(crate::state::Task::Script(i));
            }
        }
        ScriptMode::Sync | ScriptMode::Defer => {}
    }
}

/// Pede um script (ou acha no cache das pré-cargas).
fn fetch_script(s: &mut State, idx: usize, url: &str) {
    let asker = rush_csp::Asker {
        integrity: s.scripts[idx].integrity.clone(),
        ..s.doc
            .element(s.scripts[idx].node)
            .map(|e| rush_engine::asker_of(e, false))
            .unwrap_or_default()
    };
    // O texto guardado não tem mais os bytes que o `integrity` confere.
    if !asker.integrity.is_empty() && matches!(s.script_cache.get(url), Some(Some(Ok(_)))) {
        s.script_cache.remove(url);
    }
    if let Some(entry) = s.script_cache.get(url) {
        match entry {
            Some(Ok(text)) => {
                let text = text.clone();
                let rec = &mut s.scripts[idx];
                rec.text = Some(text);
                rec.status = ScriptStatus::Ready;
                arrived(s, idx);
                return;
            }
            Some(Err(_)) => {
                s.scripts[idx].status = ScriptStatus::Failed;
                arrived(s, idx);
                return;
            }
            None => {
                // Pré-carga em curso: espera por ela (agora com pressa).
                s.net.promote(url);
                s.script_waiters.push((url.to_string(), idx));
                return;
            }
        }
    }
    s.script_cache.insert(url.to_string(), None);
    s.script_waiters.push((url.to_string(), idx));
    let classic = !s.scripts[idx].module;
    s.request_script(url, asker, crate::net::PRIO_HIGH, classic);
}

/// `<link rel=modulepreload>` e afins, descrito por `by`: começa a buscar já.
pub(crate) fn prefetch(s: &mut State, url: &str, by: rush_csp::Asker, classic: bool) {
    if s.script_cache.contains_key(url) || !s.policy.allows(rush_csp::Kind::Script, url, &by) {
        return;
    }
    s.script_cache.insert(url.to_string(), None);
    s.request_script(url, by, crate::net::PRIO_PRELOAD, classic);
}

/// Resposta de um script (ou pré-carga): guarda no cache e acorda quem
/// esperava.
pub(crate) fn on_response(s: &mut State, url: &str, result: Result<rush_engine::Resource, String>) {
    let waiting: Vec<usize> = s
        .script_waiters
        .iter()
        .filter(|(u, _)| u == url)
        .map(|w| w.1)
        .collect();
    // Cada elemento confere o seu `integrity`.
    let body = result.as_ref().map_or(&[][..], |r| &r.body);
    let changed: Vec<usize> = waiting
        .iter()
        .copied()
        .filter(|&i| !rush_csp::integrity_ok(&s.scripts[i].integrity, body))
        .collect();
    let entry = match result {
        Ok(res) if (200..300).contains(&res.status) || res.status == 0 => {
            let page = Some(s.net.encoding);
            Ok(rush_engine::decode_in(&res.body, &res.content_type, page).0)
        }
        Ok(res) => Err(format!("HTTP {}", res.status)),
        Err(e) => Err(e),
    };
    if let Err(e) = &entry {
        s.log(&format!("[js] script {url}: {e}"));
    }
    s.script_waiters.retain(|(u, _)| u != url);
    for idx in waiting {
        let rec = &mut s.scripts[idx];
        match &entry {
            Ok(_) if changed.contains(&idx) => rec.status = ScriptStatus::Failed,
            Ok(t) => {
                rec.text = Some(t.clone());
                rec.status = ScriptStatus::Ready;
            }
            Err(_) => rec.status = ScriptStatus::Failed,
        }
        arrived(s, idx);
    }
    crate::sheets::preloaded(s, url, entry.is_ok());
    // Módulos esperando dependências.
    crate::modules::on_fetched(s, url, entry.is_ok());
    if let Ok(t) = &entry {
        crate::modules::warm(s, url, t);
    }
    s.script_cache.insert(url.to_string(), Some(entry));
}

/// `<script type="importmap">`: junta o mapa ao da página. Devolve se o
/// script era um import map (que nunca executa).
fn import_map(s: &mut State, id: NodeId) -> bool {
    let Some(e) = s.doc.element(id) else {
        return false;
    };
    if !e
        .attr("type")
        .is_some_and(|t| t.trim().eq_ignore_ascii_case("importmap"))
    {
        return false;
    }
    // Import maps externos (`src`) não existem no HTML.
    if e.attr("src").is_some() {
        s.log("[js] importmap com src é ignorado");
        return true;
    }
    let text = s.doc.text_content(id);
    let base = s.base_url();
    if let Err(m) = s.import_map.add(&text, &base) {
        s.log(&format!("[js] {m}"));
    }
    true
}

/// Acha os scripts do documento carregado (chamado uma vez, no início).
pub(crate) fn discover(s: &mut State) {
    let ids: Vec<NodeId> = s
        .doc
        .descendants(NodeId::ROOT)
        .filter(|&n| s.doc.is_tag(n, "script"))
        .collect();
    let base = s.base_url();
    for id in ids {
        s.started_scripts.insert(id);
        let denied = s.denied.contains(&id);
        if denied && s.doc.element(id).is_some_and(|e| e.attr("src").is_none()) {
            continue;
        }
        if import_map(s, id) {
            continue;
        }
        let Some(module) = script_kind(s, id) else {
            continue;
        };
        let e = s.doc.element(id).expect("script é elemento");
        let src = e.attr("src").map(str::trim).filter(|v| !v.is_empty());
        let url = src.and_then(|h| crate::url::resolve(&base, h));
        if src.is_some() && url.is_none() {
            continue;
        }
        let is_async = e.attr("async").is_some();
        let mode = if module {
            if is_async {
                ScriptMode::Async
            } else {
                ScriptMode::Defer
            }
        } else if url.is_some() && is_async {
            ScriptMode::Async
        } else if url.is_some() && e.attr("defer").is_some() {
            ScriptMode::Defer
        } else {
            ScriptMode::Sync
        };
        let text = if url.is_none() {
            Some(s.doc.text_content(id))
        } else {
            None
        };
        let asker = rush_engine::asker_of(e, true);
        if !denied && !asker.nonce.is_empty() && s.policy.any() {
            s.script_nonce = asker.nonce;
        }
        let idx = s.scripts.len();
        s.scripts.push(ScriptRec {
            integrity: asker.integrity,
            node: id,
            module,
            mode,
            url: url.clone(),
            status: if denied {
                ScriptStatus::Failed
            } else if text.is_some() {
                ScriptStatus::Ready
            } else {
                ScriptStatus::Fetching
            },
            text,
        });
        match mode {
            ScriptMode::Sync => s.parser_queue.push_back(idx),
            ScriptMode::Defer => s.defer_queue.push_back(idx),
            ScriptMode::Async => s.async_pending += 1,
            ScriptMode::Ordered => unreachable!("só para os inseridos por JS"),
        }
        if let Some(u) = url.filter(|_| !denied) {
            fetch_script(s, idx, &u);
        } else if mode == ScriptMode::Async {
            arrived(s, idx);
        }
    }
}

/// `script.async`: o atributo, ou o padrão de quem nasceu por JS enquanto a
/// página não mexe nele ("force async" no HTML).
pub(crate) fn is_async(s: &State, id: NodeId) -> bool {
    s.doc.element(id).is_some_and(|e| e.attr("async").is_some())
        || !s.started_scripts.contains(&id) && !s.async_unforced.contains(&id)
}

/// Um `<script>` foi conectado ao documento por JS.
pub(crate) fn on_connected(rt: &mut Runtime, id: NodeId) {
    let idx = with(|s| {
        if s.started_scripts.contains(&id) || !s.doc.is_connected(id) {
            return None;
        }
        if s.doc.element(id)?.attr("src").is_none()
            && !s.doc.text_content(id).is_empty()
            && script_kind(s, id).is_none()
            && may_run(s, id, None)
            && import_map(s, id)
        {
            s.started_scripts.insert(id);
            return None;
        }
        let module = script_kind(s, id)?;
        let e = s.doc.element(id)?;
        let src = e
            .attr("src")
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string);
        let text = s.doc.text_content(id);
        if src.is_none() && text.is_empty() {
            // Sem conteúdo ainda: roda quando ganhar `src` ou texto.
            return None;
        }
        let in_order = !is_async(s, id);
        s.started_scripts.insert(id);
        let base = s.base_url();
        let url = src.as_deref().and_then(|h| crate::url::resolve(&base, h));
        let bad = src.is_some() && url.is_none();
        let denied = !bad && !may_run(s, id, url.as_deref());
        if denied && url.is_none() {
            return None;
        }
        if bad || denied {
            s.tasks.push_back(crate::state::Task::Event {
                target: Target::Node(id),
                kind: "error",
                bubbles: false,
            });
            return None;
        }
        let integrity = s.doc.element(id)?.attr("integrity").unwrap_or("").into();
        let idx = s.scripts.len();
        let mode = if in_order && url.is_some() {
            s.ordered_queue.push_back(idx);
            ScriptMode::Ordered
        } else {
            ScriptMode::Async
        };
        s.scripts.push(ScriptRec {
            integrity,
            node: id,
            module,
            mode,
            url: url.clone(),
            status: if url.is_some() {
                ScriptStatus::Fetching
            } else {
                ScriptStatus::Ready
            },
            text: url.is_none().then_some(text),
        });
        if let Some(u) = url {
            fetch_script(s, idx, &u);
            return None;
        }
        Some(idx)
    });
    // Inline inserido por JS: roda já (módulo inline espera as dependências).
    if let Some(idx) = idx {
        run(rt, idx);
    }
}

/// Roda o script `idx` (ou dispara `error` se falhou).
pub(crate) fn run(rt: &mut Runtime, idx: usize) {
    let (node, module, status, url, text, external) = with(|s| {
        let r = &mut s.scripts[idx];
        let st = r.status;
        if st != ScriptStatus::Done {
            r.status = ScriptStatus::Done;
        }
        (
            r.node,
            r.module,
            st,
            r.url.clone(),
            r.text.take(),
            r.url.is_some(),
        )
    });
    match status {
        ScriptStatus::Done | ScriptStatus::Fetching => {}
        ScriptStatus::Failed => {
            fire(rt, Target::Node(node), "error", false);
        }
        ScriptStatus::Ready if module => {
            let name = url.clone().unwrap_or_else(|| with(|s| s.url.href()));
            crate::modules::start(rt, node, &name, text.unwrap_or_default(), external);
        }
        ScriptStatus::Ready => {
            // Numerados: as ferramentas de desenvolvedor os separam pelo nome.
            let name = url.unwrap_or_else(|| {
                with(|s| {
                    s.inline_scripts += 1;
                    format!("{}#inline-{}", s.url.href(), s.inline_scripts)
                })
            });
            execute_classic(rt, node, &text.unwrap_or_default(), &name);
            if external {
                fire(rt, Target::Node(node), "load", false);
            }
            if let Some(u) = with(|s| {
                s.scripts[idx].url.clone().filter(|u| {
                    s.modules_pending == 0
                        && s.module_jobs.iter().all(|j| j.done)
                        && !s.script_waiters.iter().any(|(w, _)| w == u)
                        && !s.scripts.iter().enumerate().any(|(i, r)| {
                            i != idx
                                && r.status != ScriptStatus::Done
                                && r.url.as_deref() == Some(u.as_str())
                        })
                })
            }) {
                with(|s| {
                    s.script_cache.remove(&u);
                });
            }
        }
    }
}

/// Avalia um script clássico com `document.currentScript` apontando para ele.
pub(crate) fn execute_classic(rt: &mut Runtime, node: NodeId, text: &str, name: &str) {
    let (prev, writing) = with(|s| {
        let w = std::mem::take(&mut s.writing);
        (s.current_script.replace(node), w)
    });
    let t0 = Instant::now();
    let r = rt.eval_script(text, name);
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    if let Err(e) = r {
        crate::report_error(rt, &e);
    }
    // "Clean up after running script": com a pilha JS vazia, as
    // microtarefas rodam ainda com `currentScript` apontando para o script
    // (o Turbopack do Next.js depende disso).
    if !rush_js::embed::js_running(rt) {
        crate::checkpoint(rt);
    }
    crate::write::finish(rt, node);
    with(|s| {
        s.current_script = prev;
        s.writing = writing;
        s.stats.scripts_run += 1;
        s.stats.script_ms += ms;
        if ms > 50.0 {
            let short = name.rsplit('/').next().unwrap_or(name).to_string();
            s.log(&format!("[js] {short}: {ms:.0} ms"));
        }
    });
}

/// Avança os scripts do parser e os eventos do ciclo de vida do
/// documento. Chamado pelo laço de eventos depois de cada tarefa.
pub(crate) fn pump(rt: &mut Runtime) {
    loop {
        enum Next {
            Run(usize),
            Dcl,
            Load,
            Wait,
        }
        let next = with(|s| {
            reach(s);
            if let Some(&i) = s.parser_queue.front() {
                if s.scripts[i].status == ScriptStatus::Fetching {
                    return Next::Wait;
                }
                s.parser_queue.pop_front();
                return Next::Run(i);
            }
            if !s.dcl_fired {
                if let Some(&i) = s.defer_queue.front() {
                    if s.scripts[i].status == ScriptStatus::Fetching {
                        return Next::Wait;
                    }
                    s.defer_queue.pop_front();
                    return Next::Run(i);
                }
                if s.modules_pending > 0 && s.module_defer_block {
                    return Next::Wait;
                }
                return Next::Dcl;
            }
            if !s.load_fired
                && s.async_pending == 0
                && s.pending_sheets == 0
                && s.modules_pending == 0
                && !s.frames.blocking()
                && !s.imgs.blocking()
                // Os `load` das imagens e folhas saem antes do da janela.
                && !s.tasks.iter().any(crate::state::Task::is_load)
            {
                return Next::Load;
            }
            Next::Wait
        });
        match next {
            Next::Run(i) => {
                run(rt, i);
                crate::checkpoint(rt);
            }
            Next::Dcl => {
                with(|s| {
                    s.dcl_fired = true;
                    s.ready_state = ReadyState::Interactive;
                });
                fire(rt, Target::Node(NodeId::ROOT), "readystatechange", false);
                crate::checkpoint(rt);
                fire(rt, Target::Node(NodeId::ROOT), "DOMContentLoaded", true);
                crate::checkpoint(rt);
            }
            Next::Load => {
                with(|s| {
                    s.load_fired = true;
                    s.ready_state = ReadyState::Complete;
                    if s.script_waiters.is_empty() && s.modules_pending == 0 {
                        s.script_cache.retain(|_, v| v.is_none());
                    }
                });
                fire(rt, Target::Node(NodeId::ROOT), "readystatechange", false);
                crate::checkpoint(rt);
                fire(rt, Target::Window, "load", false);
                crate::checkpoint(rt);
                fire(rt, Target::Window, "pageshow", false);
                crate::checkpoint(rt);
            }
            Next::Wait => return,
        }
    }
}

/// Um script `async` do parser terminou (para o evento `load`).
pub(crate) fn async_done(s: &mut State, idx: usize) {
    let r = &s.scripts[idx];
    // Só os do parser contam para o `load` (os inseridos por JS não).
    if r.mode == ScriptMode::Async && s.async_counted.insert(idx) && idx < s.parser_script_count {
        s.async_pending = s.async_pending.saturating_sub(1);
    }
}
