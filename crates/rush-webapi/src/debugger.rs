//! Fontes e depurador das ferramentas de desenvolvedor: lista de scripts,
//! pontos de parada e o que o painel pergunta enquanto a página está parada.
//! A parada em si é do `rush-js` (`Runtime::set_debugger`); o embutidor
//! entra com o gancho, que só volta quando a página deve seguir.

use std::rc::Rc;

use rush_engine::Page;
use rush_js::{PauseOn, PauseReason, Runtime, ScopeKind, Value};

pub use rush_js::Resume;

use crate::devtools::{helper_call, json_str};

use crate::WebRuntime;

/// Configuração pedida pelo painel; vale para a página atual e as próximas.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DebugConfig {
    pub on: bool,
    /// `(script, linha, condição)`; condição vazia para sempre.
    pub breakpoints: Vec<(String, u32, String)>,
    /// `never`, `uncaught` ou `all`.
    pub pause_on: String,
}

/// Página parada, do ponto de vista de quem atende o painel.
pub struct Paused<'a> {
    rt: &'a mut Runtime,
    reason: PauseReason,
    value: Value,
}

/// Gancho de parada (ver [`WebRuntime::set_debug`]).
pub type DebugHook = Rc<dyn Fn(&mut Paused<'_>) -> Resume>;

fn describe(rt: &mut Runtime, v: Value) -> String {
    helper_call(rt, "describe", &[v]).unwrap_or_else(|| "null".into())
}

impl Paused<'_> {
    /// `{reason, value, frames: [{fn, script, line, col, live}]}`.
    pub fn json(&mut self) -> String {
        let reason = match self.reason {
            PauseReason::Breakpoint => "breakpoint",
            PauseReason::Statement => "statement",
            PauseReason::Step => "step",
            PauseReason::Exception => "exception",
            PauseReason::Request => "request",
        };
        let value = match self.reason {
            PauseReason::Exception => describe(self.rt, self.value),
            _ => "null".into(),
        };
        let mut out = format!("{{\"reason\":\"{reason}\",\"value\":{value},\"frames\":[");
        for (i, f) in self.rt.debug_frames().iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"fn\":{},\"script\":{},\"line\":{},\"col\":{},\"live\":{}}}",
                f.function.as_deref().map_or("null".into(), json_str),
                json_str(&f.script),
                f.line,
                f.col,
                f.live
            ));
        }
        out.push_str("]}");
        out
    }

    /// Escopos de um quadro: `[{kind, vars: [[nome, valor]]}]`, com o `this`
    /// no primeiro e o objeto global no fim.
    pub fn scopes(&mut self, frame: usize) -> String {
        let mut out = String::from("[");
        let this = self.rt.debug_this(frame);
        let this = describe(self.rt, this);
        let mut first = true;
        for s in self.rt.debug_scopes(frame) {
            let kind = match s.kind {
                ScopeKind::Local => "local",
                ScopeKind::Block => "block",
                ScopeKind::Closure => "closure",
                ScopeKind::Module => "module",
                ScopeKind::Script => "script",
            };
            if !first {
                out.push(',');
            }
            out.push_str(&format!("{{\"kind\":\"{kind}\",\"vars\":["));
            for (i, (name, v)) in s.vars.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                let d = match v {
                    Some(v) => describe(self.rt, v),
                    None => "null".into(),
                };
                out.push_str(&format!("[{},{d}]", json_str(&name)));
            }
            out.push_str("]}");
            first = false;
        }
        let g = self.rt.global();
        let g = describe(self.rt, g);
        if !first {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"kind\":\"this\",\"vars\":[[\"this\",{this}]]}},{{\"kind\":\"global\",\"vars\":[[\"window\",{g}]]}}]"
        ));
        out
    }

    /// Avalia no quadro: `{result}` ou `{exception, text}`.
    pub fn eval(&mut self, frame: usize, src: &str) -> String {
        match self.rt.debug_eval(frame, src) {
            Ok(v) => format!("{{\"result\":{}}}", describe(self.rt, v)),
            Err(e) => {
                let d = describe(self.rt, e.value);
                let text = json_str(&format!("Uncaught {e}"));
                format!("{{\"exception\":{d},\"text\":{text}}}")
            }
        }
    }

    pub fn props(&mut self, id: u32) -> Option<String> {
        crate::devtools::props(self.rt, id)
    }

    pub fn configure(&mut self, c: &DebugConfig) {
        apply(self.rt, c);
    }

    pub fn scripts(&self) -> String {
        scripts_json(self.rt)
    }

    pub fn script_source(&self, id: u32) -> Option<String> {
        source(self.rt, id)
    }

    pub fn breakable(&mut self, name: &str) -> Vec<u32> {
        self.rt.breakable_lines(name)
    }
}

fn apply(rt: &mut Runtime, c: &DebugConfig) {
    rt.set_pause_on(match c.pause_on.as_str() {
        "all" => PauseOn::All,
        "uncaught" => PauseOn::Uncaught,
        _ => PauseOn::Never,
    });
    rt.set_breakpoints(&c.breakpoints);
}

fn scripts_json(rt: &Runtime) -> String {
    let list: Vec<String> = rt
        .page_scripts()
        .iter()
        .map(|s| {
            format!(
                "{{\"id\":{},\"name\":{},\"size\":{},\"module\":{},\"debug\":{}}}",
                s.id,
                json_str(&s.name),
                s.source.as_ref().map_or(0, |t| t.len()),
                s.module,
                s.debug
            )
        })
        .collect();
    format!("[{}]", list.join(","))
}

fn source(rt: &Runtime, id: u32) -> Option<String> {
    rt.page_scripts()
        .into_iter()
        .find(|s| s.id == id)?
        .source
        .map(|s| s.to_string())
}

impl WebRuntime {
    /// Liga ou desliga o depurador. Ligado, `hook` é chamado a cada parada,
    /// no meio do JS da página, e o que ele devolve diz como seguir. Só os
    /// scripts carregados depois de ligar param.
    pub fn set_debug(&mut self, c: &DebugConfig, hook: DebugHook) {
        if !c.on {
            self.rt.set_debugger(None);
            return;
        }
        if !self.rt.debugger_on() {
            self.rt
                .set_debugger(Some(Rc::new(move |rt, reason, value| {
                    hook(&mut Paused { rt, reason, value })
                })));
        }
        apply(&mut self.rt, c);
    }

    pub fn debug_pause_soon(&mut self) {
        self.rt.request_pause();
    }

    /// Guarda o fonte de todo script da página (com o painel aberto).
    pub fn keep_sources(&mut self, on: bool) {
        self.rt.keep_scripts(on);
    }

    /// `[{id, name, size, module, debug}]`.
    pub fn debug_scripts(&self) -> String {
        scripts_json(&self.rt)
    }

    /// Endereço de um script que já saiu da memória, para buscá-lo de novo.
    pub fn debug_script_url(&self, id: u32) -> Option<String> {
        let s = self.rt.page_scripts().into_iter().find(|s| s.id == id)?;
        (!s.name.contains("#inline-") && !s.name.starts_with("data:")).then_some(s.name)
    }

    pub fn debug_source(&self, id: u32) -> Option<String> {
        source(&self.rt, id)
    }

    /// Linhas em que dá para parar num script.
    pub fn debug_breakable(&mut self, page: &mut Page, name: &str) -> Vec<u32> {
        self.inside(page, |rt| rt.breakable_lines(name))
    }
}
