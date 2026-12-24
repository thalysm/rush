//! A política de segurança (CSP) do lado do JavaScript: código escrito na
//! página, `eval`, e os avisos do que foi barrado.

use rush_csp::{Asker, Inline, Kind};
use rush_dom::NodeId;
use rush_engine::{Credentials, Destination, Request, RequestMode};
use rush_js::{Runtime, Value};

use crate::dom::{arg, call_hook, js_str, rt_bool, str_arg, R};
use crate::state::{with, State};

/// Relatórios que uma página manda, no máximo.
const MAX_REPORTS: usize = 50;

/// `eval` e `new Function` (o gancho do `rush-js`).
pub(crate) fn may_eval(_: &mut Runtime, code: &str) -> bool {
    with(|s| s.policy.eval(code))
}

pub(crate) fn may_wasm() -> bool {
    with(|s| s.policy.wasm())
}

/// Um `<style>` entrou no documento ou mudou: a política deixa?
pub(crate) fn screen_style(s: &mut State, id: NodeId) {
    if !s.policy.any() || !s.doc.is_connected(id) {
        return;
    }
    let css = s.doc.text_content(id);
    let nonce = s.doc.element(id).and_then(|e| e.attr("nonce"));
    if css.trim().is_empty() || s.policy.inline(Inline::Style, nonce.unwrap_or(""), &css) {
        s.denied.remove(&id);
    } else {
        s.denied.insert(id);
    }
}

/// `setAttribute('style', …)` e o `style=` de um HTML escrito por script.
pub(crate) fn may_style(s: &State, css: &str) -> bool {
    s.policy.inline(Inline::StyleAttr, "", css)
}

/// `N.handler(código, daJanela)`: a função de um `on…="código"`, ou `null` se
/// a política não deixa.
fn handler(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let code = str_arg(rt, args, 0)?;
    if !with(|s| s.policy.inline(Inline::Handler, "", &code)) {
        return Ok(Value::Null);
    }
    // O código enxerga o elemento, o formulário e o documento, como manda o
    // HTML (`onclick="submit()"`, `onchange="value = ''"`).
    let (params, scope) = match rt_bool(rt, arg(args, 1)) {
        true => ("event, source, lineno, colno, error", "with (document)"),
        false => (
            "event",
            "with (this.ownerDocument || document) with (this.form || {}) with (this)",
        ),
    };
    let src = format!("(function anonymous({params}\n) {{\n{scope} {{{code}\n}}\n}})");
    rt.eval_script(&src, "anonymous").map_err(|e| e.value)
}

/// `N.runUrl(código)`: um endereço `javascript:`.
fn run_url(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let code = str_arg(rt, args, 0)?;
    if with(|s| s.policy.inline(Inline::Navigation, "", &code)) {
        rt.eval_script(&code, "javascript:").map_err(|e| e.value)?;
    }
    Ok(Value::Undefined)
}

/// `N.mayConnect(url)`: `fetch` de um `blob:`, que não passa pela rede.
fn may_connect(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let url = str_arg(rt, args, 0)?;
    let by = Asker::default();
    Ok(Value::Bool(with(|s| {
        s.policy.fetch(Kind::Connect, &url, false, &by)
    })))
}

pub(crate) fn install(rt: &mut Runtime, n: Value) {
    rt.set_eval_gate(may_eval);
    rt.define_function(n, "handler", handler, 2);
    rt.define_function(n, "runUrl", run_url, 1);
    rt.define_function(n, "mayConnect", may_connect, 1);
}

/// O que foi barrado vira evento na página e, se a política pede, relatório
/// ao site.
pub(crate) fn deliver(rt: &mut Runtime) {
    for v in with(|s| s.policy.take_violations()) {
        let how = if v.report_only { "report" } else { "enforce" };
        with(|s| {
            s.log(&format!(
                "[csp] {how}: {} barrou {}",
                v.directive, v.blocked
            ))
        });
        let texts = [
            &*v.document,
            &*v.blocked,
            &*v.directive,
            &*v.policy,
            &*v.sample,
            how,
        ];
        let mut args = Vec::with_capacity(texts.len());
        for t in texts {
            let t = js_str(rt, t);
            args.push(rt.temp_root(t));
        }
        call_hook(rt, "violation", &args);
        with(|s| report(s, &v));
    }
}

fn report(s: &mut State, v: &rush_csp::Violation) {
    for to in &v.report_to {
        let key = format!("{to} {} {}", v.directive, v.blocked);
        if s.reported.len() >= MAX_REPORTS || !s.reported.insert(key) {
            continue;
        }
        let doc = s.url.href();
        let mut req = Request::subresource(to, Destination::Other, Some(&doc))
            .with_header("content-type", "application/csp-report")
            .with_body(v.report().into_bytes());
        req.method = "POST".into();
        req.mode = RequestMode::NoCors;
        req.credentials = Credentials::SameOrigin;
        s.net
            .start(req, crate::net::PRIO_SPECULATIVE, s.loader.clone());
    }
}
