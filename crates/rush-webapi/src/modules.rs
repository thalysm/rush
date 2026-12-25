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

/// Um `import()` dinâmico esperando o módulo principal e suas dependências estáticas.
pub(crate) struct DynamicImportJob {
    pub url: String,
    pub promise: Option<rush_js::Root>,
    pub waiting: HashSet<String>,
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
        // `import("./" + nome)`: só o prefixo é literal; não há o que buscar.
        if !matches!(
            rest[end + 1..].trim_start().as_bytes().first(),
            Some(b')' | b',')
        ) {
            continue;
        }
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
        let Ok(dep) = resolve_spec(s, &spec, url) else {
            continue;
        };
        let by = s.module_asker();
        if s.script_cache.contains_key(&dep) || !s.policy.allows(rush_csp::Kind::Script, &dep, &by)
        {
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

/// Especificadores dos `import`/`export ... from` do módulo: os do começo
/// e os que vêm depois de código (o GitHub põe os seus no fim do bundle).
pub(crate) fn scan_imports(src: &str) -> Vec<String> {
    let mut out = scan_head_imports(src);
    for spec in scan_late_imports(src) {
        if !out.contains(&spec) {
            out.push(spec);
        }
    }
    out
}

/// Declarações `import`/`export ... from` em qualquer ponto, logo depois
/// de um limite de instrução (`;`, `}` ou quebra de linha). É só para a
/// pré-carga: um falso positivo (texto igual dentro de uma string) custa
/// um pedido a mais; quem resolve de verdade é o motor.
fn scan_late_imports(src: &str) -> Vec<String> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'$';
    for kw in ["import", "export"] {
        let mut from = 0;
        while let Some(p) = src[from..].find(kw) {
            let at = from + p;
            from = at + kw.len();
            // Antes: começo, ou `;`/`}`/quebra de linha (pulando espaços).
            let mut k = at;
            while k > 0 && matches!(b[k - 1], b' ' | b'\t' | b'\r') {
                k -= 1;
            }
            if k > 0 && !matches!(b[k - 1], b';' | b'}' | b'\n') {
                continue;
            }
            let mut i = from;
            while i < b.len() && (b[i] as char).is_whitespace() {
                i += 1;
            }
            let Some(&c) = b.get(i) else { break };
            let quote = c == b'"' || c == b'\'';
            let ok = match kw {
                "import" => quote || c == b'*' || c == b'{' || (ident(c) && !c.is_ascii_digit()),
                _ => c == b'*' || c == b'{',
            };
            if !ok || b.get(at + kw.len()).copied().is_some_and(ident) {
                continue;
            }
            let fine = |s: &str| !s.contains('\n') && s.len() <= 512;
            if kw == "import" && quote {
                let start = i + 1;
                if let Some(e) = src[start..].find(c as char) {
                    let spec = &src[start..start + e];
                    if fine(spec) {
                        out.push(spec.to_string());
                    }
                }
                continue;
            }
            // Só olha uma janela curta: declarações reais são pequenas.
            let end = (i + 4096).min(b.len());
            let end = (end..=b.len())
                .find(|&e| src.is_char_boundary(e))
                .unwrap_or(b.len());
            let mut j = 0;
            let mut found = Vec::new();
            if find_from(&src[i..end], &mut j, &mut found) {
                out.extend(found.into_iter().filter(|s| fine(s)));
            }
        }
    }
    out
}

/// Especificadores dos `import`/`export ... from` do começo do módulo.
fn scan_head_imports(src: &str) -> Vec<String> {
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
    let mut skipped = 0;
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
                // Uma instrução curta antes dos imports, como o
                // `performance.mark("...")` que o GitHub põe no topo (os
                // `import` são içados, então os de depois contam).
                if skipped < 4 {
                    if let Some(end) = short_statement(b, i) {
                        skipped += 1;
                        i = end;
                        continue;
                    }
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

/// Fim (depois do `;`) de uma instrução curta sem blocos a partir de `i`:
/// uma chamada ou atribuição simples, em até 400 bytes. `None` se não é.
fn short_statement(b: &[u8], i: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut j = i;
    while j < b.len() && j - i < 400 {
        match b[j] {
            b'"' | b'\'' | b'`' => {
                let q = b[j];
                j += 1;
                while j < b.len() && b[j] != q {
                    if b[j] == b'\\' {
                        j += 1;
                    }
                    j += 1;
                }
            }
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            b'{' | b'}' => return None,
            b';' if depth == 0 => return Some(j + 1),
            b'\n' if depth == 0 => return Some(j + 1),
            _ => {}
        }
        j += 1;
    }
    None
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

/// URL de um especificador, passando pelo `importmap` da página
/// (especificadores "nus" como `react` só resolvem por ele).
pub(crate) fn resolve_spec(s: &State, spec: &str, referrer: &str) -> Result<String, String> {
    s.import_map.resolve(spec, referrer)
}

/// Varre as dependências de `text` e pede as que faltam. Devolve as que
/// ainda estão em busca.
fn expand(s: &mut State, job_seen: &mut HashSet<String>, url: &str, text: &str) -> HashSet<String> {
    let mut waiting = HashSet::new();
    let mut stack: Vec<(String, String)> = vec![(url.to_string(), text.to_string())];
    while let Some((u, t)) = stack.pop() {
        for spec in scan_imports(&t) {
            let Ok(dep) = resolve_spec(s, &spec, &u) else {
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
    for i in 0..s.dyn_imports.len() {
        if s.dyn_imports[i].done || !s.dyn_imports[i].waiting.remove(url) {
            continue;
        }
        if ok {
            s.tasks.push_back(Task::DynImportCheck(i, url.to_string()));
        } else if s.dyn_imports[i].waiting.is_empty() {
            s.tasks.push_back(Task::DynImport(i));
        }
    }
}

/// Tarefa: `url` chegou para o `import()` dinâmico `idx`; varre e talvez resolve.
pub(crate) fn check_dynamic(rt: &mut Runtime, idx: usize, url: &str) {
    let ready = with(|s| {
        if !s.dyn_imports.get(idx).is_some_and(|j| !j.done) {
            return false;
        }
        let text = match s.script_cache.get(url) {
            Some(Some(Ok(t))) => t.clone(),
            _ => String::new(),
        };
        let mut seen = std::mem::take(&mut s.dyn_imports[idx].seen);
        let more = expand(s, &mut seen, url, &text);
        let job = &mut s.dyn_imports[idx];
        job.seen = seen;
        job.waiting.extend(more);
        job.waiting.is_empty() && !job.done
    });
    if ready {
        evaluate_dynamic(rt, idx);
    }
}

/// Conclui o `import()` dinâmico `idx` (grafo já no cache ou erro de rede).
pub(crate) fn evaluate_dynamic(rt: &mut Runtime, idx: usize) {
    let job = with(|s| {
        let j = s.dyn_imports.get_mut(idx)?;
        if j.done {
            return None;
        }
        j.done = true;
        j.seen = HashSet::new();
        j.waiting = HashSet::new();
        let promise = j.promise.take()?;
        let url = j.url.clone();
        let res = match s.script_cache.get(&url) {
            Some(Some(Ok(t))) => Ok((url.clone(), t.clone())),
            Some(Some(Err(e))) => Err(e.clone()),
            _ => Err(format!("módulo indisponível: {url}")),
        };
        s.modules_pending = s.modules_pending.saturating_sub(1);
        Some((promise, url, res))
    });
    let Some((promise, url, res)) = job else {
        return;
    };
    let t0 = std::time::Instant::now();
    rt.finish_dynamic_import(promise, res);
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    with(|s| {
        s.stats.scripts_run += 1;
        s.stats.script_ms += ms;
        let short = url.rsplit('/').next().unwrap_or(&url).to_string();
        s.log(&format!("[js] import() assíncrono {short}: {ms:.0} ms"));
    });
}

/// Tarefa: `url` chegou para o módulo `idx`; varre e talvez avalie.
pub(crate) fn check(rt: &mut Runtime, idx: usize, url: &str) {
    let ready = with(|s| {
        if !s.module_jobs.get(idx).is_some_and(|j| !j.done) {
            return false;
        }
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
        let j = s.module_jobs.get_mut(idx)?;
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
    let r = if external {
        rt.eval_module(&url, &text)
    } else {
        rt.eval_inline_module(&url, &text)
    };
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    with(|s| {
        s.modules_pending = s.modules_pending.saturating_sub(1);
        s.stats.scripts_run += 1;
        s.stats.script_ms += ms;
        let short = url.rsplit('/').next().unwrap_or(&url).to_string();
        s.log(&format!("[js] módulo {short}: {ms:.0} ms"));
        // Libera o que o módulo avaliado guardava (o rush-js tem o código).
        // A entrada fica: tarefas na fila ainda se referem a ela pelo índice.
        if let Some(j) = s.module_jobs.get_mut(idx) {
            j.seen = HashSet::new();
            j.waiting = HashSet::new();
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

/// Instala os carregadores de módulos (assíncrono para `import()` e síncrono
/// como reserva para dependências estáticas já pré-carregadas).
pub(crate) fn install_loader(rt: &mut Runtime) {
    rt.set_async_module_loader(|spec, referrer, promise| {
        let url = with(|s| resolve_spec(s, spec, referrer))?;
        with(|s| match s.script_cache.get(&url).cloned() {
            Some(Some(Ok(text))) => {
                let mut seen = HashSet::new();
                seen.insert(url.clone());
                let waiting = expand(s, &mut seen, &url, &text);
                if waiting.is_empty() {
                    Ok(Some((url, text)))
                } else {
                    s.modules_pending += 1;
                    s.dyn_imports.push(DynamicImportJob {
                        url,
                        promise: Some(promise),
                        waiting,
                        seen,
                        done: false,
                    });
                    Ok(None)
                }
            }
            Some(Some(Err(e))) => Err(e),
            Some(None) => {
                s.net.promote(&url);
                let mut waiting = HashSet::new();
                waiting.insert(url.clone());
                let mut seen = HashSet::new();
                seen.insert(url.clone());
                s.modules_pending += 1;
                s.dyn_imports.push(DynamicImportJob {
                    url,
                    promise: Some(promise),
                    waiting,
                    seen,
                    done: false,
                });
                Ok(None)
            }
            None => {
                s.script_cache.insert(url.clone(), None);
                s.request(&url, Purpose::Prefetch(url.clone()));
                let mut waiting = HashSet::new();
                waiting.insert(url.clone());
                let mut seen = HashSet::new();
                seen.insert(url.clone());
                s.modules_pending += 1;
                s.dyn_imports.push(DynamicImportJob {
                    url,
                    promise: Some(promise),
                    waiting,
                    seen,
                    done: false,
                });
                Ok(None)
            }
        })
    });
    rt.set_module_loader(|spec, referrer| {
        let url = with(|s| resolve_spec(s, spec, referrer))?;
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

#[cfg(test)]
mod tests {
    use super::{scan_dynamic, scan_imports};

    #[test]
    fn so_import_dinamico_literal() {
        // GitHub e MDN pediam o prefixo de `import("./" + nome)` à rede.
        let src =
            "import('./a.js');import(\"./\"+x+\".js\");import(`./b.js`, {});import(\"./c.js\" )";
        assert_eq!(scan_dynamic(src), ["./a.js", "./b.js", "./c.js"]);
    }

    #[test]
    fn imports_after_a_short_leading_statement() {
        // Topo dos módulos do github.com.
        let src = "performance.mark(\"js-parse-end:a.js\");\nimport*as e from\"react-dom/client\";\
                   import{x as i}from\"./wp-runtime.js\";export const a=1;import\"./late.js\"";
        assert_eq!(
            scan_imports(src),
            ["react-dom/client", "./wp-runtime.js", "./late.js"]
        );
        // Imports depois do código (o fim dos bundles do GitHub).
        let src = "if (a) { b() }\nconst x=import.meta.url;import{__webpack_require__ as i}from\"./wp.js\";\
                   var a=1;import*as o from\"./app.js\";i.C(o);export{a}from\"./re.js\";export{a};";
        assert_eq!(scan_imports(src), ["./wp.js", "./app.js", "./re.js"]);
        // `import(` dinâmico, `import.meta` e nomes como `imports` não contam.
        assert!(
            scan_imports("x;import(\"a\");y;import.meta;var imports={};z;exports.a=1").is_empty()
        );
    }
}
