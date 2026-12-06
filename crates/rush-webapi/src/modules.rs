//! Scripts `type=module` sobre a API de módulos do `rush-js`
//! (`set_module_loader` + `eval_module`).
//!
//! O carregador do `rush-js` é síncrono. Para não travar a página esperando
//! a rede, o grafo estático é buscado antes, em paralelo: lemos os `import`
//! do topo de cada módulo (os empacotadores — Vite, Rollup, webpack — põem
//! todos no começo) e pedimos as dependências; só quando o grafo inteiro
//! está no cache o módulo é avaliado. `import()` dinâmico e imports que a
//! varredura não viu caem no carregador, que espera a resposta (reaproveitando
//! uma pré-carga em curso, como as de `<link rel=modulepreload>`).

use std::collections::HashSet;
use std::time::Duration;

use rush_dom::NodeId;
use rush_js::Runtime;

use crate::dom::fire;
use crate::state::{with, Purpose, State, Target, Task};

/// Um módulo de `<script type=module>` esperando as dependências.
pub(crate) struct ModuleJob {
    pub node: NodeId,
    pub url: String,
    pub text: String,
    pub external: bool,
    /// URLs ainda em busca.
    pub waiting: HashSet<String>,
    /// URLs já vistas no grafo (para não varrer de novo).
    pub seen: HashSet<String>,
    pub done: bool,
}

/// Especificadores literais de `import("...")` dinâmicos em qualquer
/// ponto do código (rotas preguiçosas do Vite, chunks do webpack).
pub(crate) fn scan_dynamic(src: &str) -> Vec<String> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(p) = src[from..].find("import(") {
        let at = from + p;
        from = at + 7;
        let prev = at.checked_sub(1).map(|i| b[i]);
        if prev.is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'$' || c == b'.') {
            continue;
        }
        let mut i = from;
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let Some(&q) = b.get(i) else { break };
        if q != b'"' && q != b'\'' && q != b'`' {
            continue;
        }
        let rest = &src[i + 1..];
        let Some(end) = rest.find(q as char) else {
            continue;
        };
        let spec = &rest[..end];
        if spec.is_empty() || spec.contains("${") || spec.contains('\n') || spec.len() > 512 {
            continue;
        }
        out.push(spec.to_string());
    }
    out
}

/// Teto de módulos buscados de antemão por página (`warm`).
const WARM_MAX: usize = 96;

/// Chegou o texto de um script: busca em segundo plano os `import`
/// estáticos e os `import()` literais dele, para que o carregador síncrono
/// (que roda o `import()` dinâmico) ache tudo no cache em vez de esperar a
/// rede módulo a módulo.
pub(crate) fn warm(s: &mut State, url: &str, text: &str) {
    if s.warmed >= WARM_MAX {
        return;
    }
    let mut specs = scan_imports(text);
    specs.extend(scan_dynamic(text));
    for spec in specs {
        let Ok(dep) = resolve_spec(&spec, url) else {
            continue;
        };
        if s.script_cache.contains_key(&dep) {
            continue;
        }
        if s.warmed >= WARM_MAX {
            break;
        }
        s.warmed += 1;
        s.script_cache.insert(dep.clone(), None);
        s.request_prio(
            &dep,
            Purpose::Prefetch(dep.clone()),
            crate::net::PRIO_SPECULATIVE,
        );
    }
}

/// Especificadores dos `import`/`export ... from` do começo do módulo.
pub(crate) fn scan_imports(src: &str) -> Vec<String> {
    let b = src.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    let skip_ws = |i: &mut usize| loop {
        while *i < b.len() && (b[*i] as char).is_whitespace() {
            *i += 1;
        }
        if b[*i..].starts_with(b"//") {
            while *i < b.len() && b[*i] != b'\n' {
                *i += 1;
            }
        } else if b[*i..].starts_with(b"/*") {
            match src[*i + 2..].find("*/") {
                Some(e) => *i += e + 4,
                None => *i = b.len(),
            }
        } else {
            return;
        }
    };
    let read_str = |i: &mut usize| -> Option<String> {
        let q = *b.get(*i)?;
        if q != b'"' && q != b'\'' {
            return None;
        }
        let start = *i + 1;
        let mut j = start;
        while j < b.len() && b[j] != q {
            if b[j] == b'\\' {
                j += 1;
            }
            j += 1;
        }
        *i = (j + 1).min(b.len());
        src.get(start..j.min(b.len())).map(str::to_string)
    };
    // Diretiva "use strict" e afins no topo.
    loop {
        skip_ws(&mut i);
        if i >= b.len() {
            return out;
        }
        let word_end = b[i..]
            .iter()
            .position(|c| !(c.is_ascii_alphanumeric() || *c == b'_' || *c == b'$'))
            .map_or(b.len(), |p| i + p);
        let word = &src[i..word_end];
        match word {
            "import" => {
                i = word_end;
                skip_ws(&mut i);
                if i >= b.len() || b[i] == b'(' || b[i] == b'.' {
                    return out;
                }
                if let Some(s) = read_str(&mut i) {
                    out.push(s);
                } else if !find_from(src, &mut i, &mut out) {
                    return out;
                }
            }
            "export" => {
                i = word_end;
                skip_ws(&mut i);
                if i < b.len() && (b[i] == b'{' || b[i] == b'*') {
                    // `export {a} from "x"` ou `export * from "x"`; sem `from`, acabou.
                    if !find_from(src, &mut i, &mut out) {
                        return out;
                    }
                } else {
                    return out;
                }
            }
            "" if b[i] == b'"' || b[i] == b'\'' => {
                read_str(&mut i);
            }
            _ => {
                if b[i] == b';' {
                    i += 1;
                    continue;
                }
                return out;
            }
        }
        skip_ws(&mut i);
        if i < b.len() && b[i] == b';' {
            i += 1;
        }
    }
}

/// Avança até `from "x"` (dentro de uma declaração de import/export) e
/// guarda o especificador. `false` se a declaração terminou sem `from`.
fn find_from(src: &str, i: &mut usize, out: &mut Vec<String>) -> bool {
    let b = src.as_bytes();
    let mut depth = 0i32;
    while *i < b.len() {
        let c = b[*i];
        match c {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            b';' if depth <= 0 => return false,
            b'"' | b'\'' => {
                // Strings dentro das chaves (`import {"a b" as c}`).
                let q = c;
                *i += 1;
                while *i < b.len() && b[*i] != q {
                    *i += 1;
                }
            }
            b'f' if depth <= 0 && src[*i..].starts_with("from") => {
                let prev_ok = *i == 0
                    || !(b[*i - 1].is_ascii_alphanumeric()
                        || b[*i - 1] == b'_'
                        || b[*i - 1] == b'$');
                let after = b.get(*i + 4).copied().unwrap_or(b' ');
                if prev_ok && !(after.is_ascii_alphanumeric() || after == b'_' || after == b'$') {
                    *i += 4;
                    while *i < b.len() && (b[*i] as char).is_whitespace() {
                        *i += 1;
                    }
                    let q = b.get(*i).copied().unwrap_or(0);
                    if q == b'"' || q == b'\'' {
                        let start = *i + 1;
                        let mut j = start;
                        while j < b.len() && b[j] != q {
                            j += 1;
                        }
                        out.push(src[start..j.min(b.len())].to_string());
                        *i = (j + 1).min(b.len());
                        return true;
                    }
                    return false;
                }
            }
            _ => {}
        }
        *i += 1;
    }
    false
}

/// URL de um especificador. Especificadores "nus" (`react`) precisariam de
/// um `importmap`, que não suportamos.
pub(crate) fn resolve_spec(spec: &str, referrer: &str) -> Result<String, String> {
    let rel = spec.starts_with("./") || spec.starts_with("../") || spec.starts_with('/');
    if !rel && !spec.contains(':') {
        return Err(format!(
            "Failed to resolve module specifier \"{spec}\". Relative references must start with either \"/\", \"./\", or \"../\"."
        ));
    }
    crate::url::resolve(referrer, spec).ok_or_else(|| format!("URL inválida: {spec}"))
}

/// Varre as dependências de `text` e pede as que faltam. Devolve as que
/// ainda estão em busca.
fn expand(s: &mut State, job_seen: &mut HashSet<String>, url: &str, text: &str) -> HashSet<String> {
    let mut waiting = HashSet::new();
    let mut stack: Vec<(String, String)> = vec![(url.to_string(), text.to_string())];
    while let Some((u, t)) = stack.pop() {
        for spec in scan_imports(&t) {
            let Ok(dep) = resolve_spec(&spec, &u) else {
                continue;
            };
            if !job_seen.insert(dep.clone()) {
                continue;
            }
            match s.script_cache.get(&dep) {
                Some(Some(Ok(dt))) => stack.push((dep.clone(), dt.clone())),
                Some(Some(Err(_))) => {}
                Some(None) => {
                    s.net.promote(&dep);
                    waiting.insert(dep);
                }
                None => {
                    s.script_cache.insert(dep.clone(), None);
                    s.request(&dep, Purpose::Prefetch(dep.clone()));
                    waiting.insert(dep);
                }
            }
        }
    }
    waiting
}

/// Começa um `<script type=module>`: busca o grafo e avalia quando completo.
pub(crate) fn start(rt: &mut Runtime, node: NodeId, url: &str, text: String, external: bool) {
    let ready = with(|s| {
        s.modules_pending += 1;
        let mut seen = HashSet::new();
        seen.insert(url.to_string());
        let waiting = expand(s, &mut seen, url, &text);
        let idx = s.module_jobs.len();
        let empty = waiting.is_empty();
        s.module_jobs.push(ModuleJob {
            node,
            url: url.to_string(),
            text,
            external,
            waiting,
            seen,
            done: false,
        });
        empty.then_some(idx)
    });
    if let Some(idx) = ready {
        evaluate(rt, idx);
    }
}

/// Chegou `url` (ok ou não): avança os módulos que esperavam por ele.
pub(crate) fn on_fetched(s: &mut State, url: &str, ok: bool) {
    for i in 0..s.module_jobs.len() {
        if s.module_jobs[i].done || !s.module_jobs[i].waiting.remove(url) {
            continue;
        }
        if ok {
            // O texto entra no cache logo depois desta chamada; varre a
            // resposta a partir da tarefa (abaixo), quando já está lá.
            s.tasks.push_back(Task::ModuleCheck(i, url.to_string()));
        } else if s.module_jobs[i].waiting.is_empty() {
            s.tasks.push_back(Task::Module(i));
        }
    }
}

/// Tarefa: `url` chegou para o módulo `idx`; varre e talvez avalie.
pub(crate) fn check(rt: &mut Runtime, idx: usize, url: &str) {
    let ready = with(|s| {
        let text = match s.script_cache.get(url) {
            Some(Some(Ok(t))) => t.clone(),
            _ => String::new(),
        };
        let mut seen = std::mem::take(&mut s.module_jobs[idx].seen);
        let more = expand(s, &mut seen, url, &text);
        let job = &mut s.module_jobs[idx];
        job.seen = seen;
        job.waiting.extend(more);
        job.waiting.is_empty() && !job.done
    });
    if ready {
        evaluate(rt, idx);
    }
}

/// Avalia o módulo `idx` (grafo já no cache).
pub(crate) fn evaluate(rt: &mut Runtime, idx: usize) {
    let job = with(|s| {
        let j = &mut s.module_jobs[idx];
        if j.done {
            return None;
        }
        j.done = true;
        Some((
            j.node,
            j.url.clone(),
            std::mem::take(&mut j.text),
            j.external,
        ))
    });
    let Some((node, url, text, external)) = job else {
        return;
    };
    let t0 = std::time::Instant::now();
    let r = rt.eval_module(&url, &text);
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    with(|s| {
        s.modules_pending = s.modules_pending.saturating_sub(1);
        s.stats.scripts_run += 1;
        s.stats.script_ms += ms;
        let short = url.rsplit('/').next().unwrap_or(&url).to_string();
        s.log(&format!("[js] módulo {short}: {ms:.0} ms"));
        // Libera o texto dos módulos já avaliados (o rush-js tem o código).
        if s.module_jobs.iter().all(|j| j.done) {
            s.module_jobs.clear();
        }
    });
    match r {
        Ok(_) => {
            if external {
                fire(rt, Target::Node(node), "load", false);
            }
        }
        Err(e) => {
            crate::report_error(rt, &e);
            if external {
                fire(rt, Target::Node(node), "error", false);
            }
        }
    }
}

/// Instala o carregador síncrono no runtime.
pub(crate) fn install_loader(rt: &mut Runtime) {
    rt.set_module_loader(|spec, referrer| {
        let url = resolve_spec(spec, referrer)?;
        loop {
            let state = with(|s| match s.script_cache.get(&url) {
                Some(Some(Ok(t))) => Some(Ok(t.clone())),
                Some(Some(Err(e))) => Some(Err(e.clone())),
                Some(None) => {
                    s.net.promote(&url);
                    None
                }
                None => {
                    s.script_cache.insert(url.clone(), None);
                    s.request(&url, Purpose::Prefetch(url.clone()));
                    s.log(&format!(
                        "[js] módulo fora da pré-carga (espera síncrona): {url}"
                    ));
                    None
                }
            });
            match state {
                Some(Ok(t)) => return Ok((url, t)),
                Some(Err(e)) => return Err(e),
                None => {
                    // Espera a rede; outras respostas viram tarefas.
                    let got = with(|s| {
                        let ev = s.net.wait(Duration::from_secs(30))?;
                        crate::net::route(s, ev);
                        Some(())
                    });
                    if got.is_none() {
                        with(|s| {
                            s.script_cache
                                .insert(url.clone(), Some(Err("tempo esgotado".into())));
                        });
                    }
                }
            }
        }
    });
}
